"""Required Rust ctypes adapter for `Extend` output planning and segment geometry.

Rust (`native/pure_core/src/curve_extend.rs`) owns:
- Join=Merge / Join=Yes / Join=No output-assembly plan and Start/End ordering;
- oriented tangent line extension segment geometry;
- arc extension angle-domain calculation and full-turn refusal.

Python here is strictly ctypes FFI marshalling; there is no Python fallback.
"""
from __future__ import annotations

import ctypes
from functools import lru_cache
import os
from pathlib import Path
import sys
from typing import NamedTuple

ERR_OK = 0
ERR_INVALID = -1
ERR_DEGENERATE = -4
ERR_FULL_TURN = -5
ERR_BEHIND_END = -6

END_CODES = {"Start": 0, "End": 1}
JOIN_CODES = {"Merge": 0, "Yes": 1, "No": 2}

BUILD_MERGED = 0
BUILD_POLYCURVE = 1
BUILD_EXTENSION_ONLY = 2


class ExtendOutputPlan(NamedTuple):
    build_mode: int
    replace_original: bool
    prepend_extension: bool


@lru_cache(maxsize=4)
def _binding(path):
    if path == "":
        raise RuntimeError(
            "NARWHAL_PURE_CORE is set to an empty string; refusing to fall back"
        )
    suffix = "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"
    library_path = (
        Path(path).expanduser() if path else Path(__file__).resolve().parent / "native" / suffix
    )
    try:
        lib = ctypes.CDLL(str(library_path))
        core_abi = lib.narwhal_pure_core_abi_version
        core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
        ext_abi = lib.narwhal_pure_core_curve_extend_abi
        ext_abi.argtypes, ext_abi.restype = [], ctypes.c_uint32
        if core_abi() != 1 or ext_abi() != 1:
            raise RuntimeError("Required Rust curve-extend ABI is stale; not replayed")

        u8_p = ctypes.POINTER(ctypes.c_uint8)
        f64_p = ctypes.POINTER(ctypes.c_double)

        fn_plan = lib.narwhal_pure_core_extend_plan_v1
        fn_plan.argtypes = [ctypes.c_uint8, ctypes.c_uint8, u8_p, u8_p, u8_p]
        fn_plan.restype = ctypes.c_int32

        fn_line = lib.narwhal_pure_core_extend_line_segment_v1
        fn_line.argtypes = [f64_p, f64_p, ctypes.c_double, ctypes.c_uint8, f64_p, f64_p]
        fn_line.restype = ctypes.c_int32

        fn_arc = lib.narwhal_pure_core_extend_arc_angles_v1
        fn_arc.argtypes = [
            ctypes.c_double,
            ctypes.c_double,
            ctypes.c_double,
            ctypes.c_double,
            ctypes.c_uint8,
            ctypes.c_uint8,
            f64_p,
            f64_p,
        ]
        fn_arc.restype = ctypes.c_int32

        fn_proj_line = lib.narwhal_pure_core_extend_project_line_v1
        fn_proj_line.argtypes = [f64_p, f64_p, f64_p, f64_p]
        fn_proj_line.restype = ctypes.c_int32

        fn_proj_arc = lib.narwhal_pure_core_extend_project_arc_v1
        fn_proj_arc.argtypes = [
            f64_p,
            f64_p,
            f64_p,
            f64_p,
            ctypes.c_double,
            ctypes.c_double,
            f64_p,
            f64_p,
        ]
        fn_proj_arc.restype = ctypes.c_int32

        return fn_plan, fn_line, fn_arc, fn_proj_line, fn_proj_arc
    except (OSError, AttributeError) as error:
        raise RuntimeError(
            "Required Rust curve-extend library unavailable; not replayed"
        ) from error


def _fns():
    return _binding(os.environ.get("NARWHAL_PURE_CORE"))


def _vec3(values):
    return (ctypes.c_double * 3)(float(values[0]), float(values[1]), float(values[2]))


def plan_output(end: str, join: str) -> ExtendOutputPlan:
    """Return Rust's Extend output-assembly plan for `(end, join)`."""
    if end not in END_CODES:
        raise ValueError(f"unknown end {end!r}; valid: Start, End")
    if join not in JOIN_CODES:
        raise ValueError(f"unknown Extend Join {join!r}; valid: Merge, Yes, No")
    out_build = ctypes.c_uint8(0xFF)
    out_replace = ctypes.c_uint8(0xFF)
    out_prepend = ctypes.c_uint8(0xFF)
    rc = _fns()[0](
        END_CODES[end],
        JOIN_CODES[join],
        ctypes.byref(out_build),
        ctypes.byref(out_replace),
        ctypes.byref(out_prepend),
    )
    if rc != ERR_OK:
        raise ValueError(f"invalid Extend output plan input ({rc})")
    if out_build.value not in (BUILD_MERGED, BUILD_POLYCURVE, BUILD_EXTENSION_ONLY):
        raise RuntimeError(f"Rust curve-extend returned invalid build_mode {out_build.value}")
    if out_replace.value not in (0, 1) or out_prepend.value not in (0, 1):
        raise RuntimeError("Rust curve-extend returned invalid boolean flag")
    return ExtendOutputPlan(
        build_mode=int(out_build.value),
        replace_original=bool(out_replace.value),
        prepend_extension=bool(out_prepend.value),
    )


def line_extension_segment(end_point, outward_tangent, length: float, end: str):
    """Return oriented `(start, end)` 3D endpoints for a tangent line extension."""
    if end not in END_CODES:
        raise ValueError(f"unknown end {end!r}; valid: Start, End")
    p = _vec3(end_point)
    t = _vec3(outward_tangent)
    out_s = (ctypes.c_double * 3)()
    out_e = (ctypes.c_double * 3)()
    rc = _fns()[1](p, t, float(length), END_CODES[end], out_s, out_e)
    if rc == ERR_DEGENERATE:
        raise ValueError(f"the curve has no tangent at its {end.lower()}")
    if rc != ERR_OK:
        raise ValueError(f"invalid line extension input ({rc})")
    return (
        (float(out_s[0]), float(out_s[1]), float(out_s[2])),
        (float(out_e[0]), float(out_e[1]), float(out_e[2])),
    )


def arc_extension_angles(
    radius: float, a0: float, a1: float, length: float, end: str, join: str
):
    """Return `(lo, hi)` angle domain for an arc extension, or raise ValueError."""
    if end not in END_CODES:
        raise ValueError(f"unknown end {end!r}; valid: Start, End")
    if join not in JOIN_CODES:
        raise ValueError(f"unknown Extend Join {join!r}; valid: Merge, Yes, No")
    out_lo = ctypes.c_double(0.0)
    out_hi = ctypes.c_double(0.0)
    rc = _fns()[2](
        float(radius),
        float(a0),
        float(a1),
        float(length),
        END_CODES[end],
        JOIN_CODES[join],
        ctypes.byref(out_lo),
        ctypes.byref(out_hi),
    )
    if rc == ERR_FULL_TURN:
        raise ValueError("arc extension reaches or exceeds a full turn (360 degrees)")
    if rc == ERR_DEGENERATE:
        raise ValueError(f"the arc has a non-positive radius ({radius!r})")
    if rc != ERR_OK:
        raise ValueError(f"invalid arc extension input ({rc})")
    return (float(out_lo.value), float(out_hi.value))


def project_line_length(end_point, outward_tangent, picked_point) -> float:
    """Project `picked_point` onto `outward_tangent` from `end_point` via Rust."""
    out_len = ctypes.c_double(0.0)
    rc = _fns()[3](
        _vec3(end_point),
        _vec3(outward_tangent),
        _vec3(picked_point),
        ctypes.byref(out_len),
    )
    if rc == ERR_BEHIND_END:
        raise ValueError(
            "Extend: dynamic extend refused -- picked point is behind or at the curve end "
            "(OURS: negative or zero extension does not shorten the curve)"
        )
    if rc == ERR_DEGENERATE:
        raise ValueError("Extend: the curve end has no tangent direction to project onto")
    if rc != ERR_OK:
        raise ValueError(f"Extend: invalid dynamic line projection input ({rc})")
    return float(out_len.value)


def project_arc_length(
    center,
    normal,
    end_point,
    outward_tangent,
    radius: float,
    existing_span: float,
    picked_point,
) -> float:
    """Project `picked_point` onto an arc continuation circle via Rust."""
    out_len = ctypes.c_double(0.0)
    rc = _fns()[4](
        _vec3(center),
        _vec3(normal),
        _vec3(end_point),
        _vec3(outward_tangent),
        float(radius),
        float(existing_span),
        _vec3(picked_point),
        ctypes.byref(out_len),
    )
    if rc == ERR_BEHIND_END:
        raise ValueError(
            "Extend: dynamic extend refused -- picked point is behind the curve end or "
            "overlaps the existing arc (OURS: negative or zero extension does not shorten the curve)"
        )
    if rc == ERR_DEGENERATE:
        raise ValueError(
            "Extend: dynamic extend refused -- picked point lies on the arc center axis "
            "or arc geometry is degenerate"
        )
    if rc != ERR_OK:
        raise ValueError(f"Extend: invalid dynamic arc projection input ({rc})")
    return float(out_len.value)
