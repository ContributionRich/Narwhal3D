"""Required Rust ctypes adapter for ExtrudeCrv / ExtrudeSrf option planning.

Rust (`native/pure_core/src/extrude_plan.rs`) owns:
- two-point Direction normalization;
- the default direction (plane normal facing the CPlane, else the CPlane's z);
- SetBasePoint signed projection distance.

Python here is strictly ctypes FFI marshalling; there is no Python fallback.
"""
from __future__ import annotations

import ctypes
from functools import lru_cache
import os
from pathlib import Path
import sys

ERR_OK = 0
ERR_INVALID = -1
ERR_DEGENERATE = -4


@lru_cache(maxsize=4)
def _binding(path):
    suffix = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.so"
    )
    library_path = Path(path).expanduser() if path else Path(__file__).parent / "native" / suffix
    try:
        lib = ctypes.CDLL(str(library_path))
        core_abi = lib.narwhal_pure_core_abi_version
        core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
        plan_abi = lib.narwhal_pure_core_extrude_plan_abi
        plan_abi.argtypes, plan_abi.restype = [], ctypes.c_uint32
        if core_abi() != 1 or plan_abi() != 1:
            raise RuntimeError("Required Rust extrude planner ABI is stale; not replayed")

        f64_p = ctypes.POINTER(ctypes.c_double)

        fn_dir = lib.narwhal_pure_core_extrude_direction_v1
        fn_dir.argtypes = [f64_p, f64_p, f64_p]
        fn_dir.restype = ctypes.c_int32

        fn_dist = lib.narwhal_pure_core_extrude_signed_distance_v1
        fn_dist.argtypes = [f64_p, f64_p, f64_p, f64_p]
        fn_dist.restype = ctypes.c_int32

        fn_default = lib.narwhal_pure_core_extrude_default_direction_v1
        fn_default.argtypes = [f64_p, f64_p, f64_p]
        fn_default.restype = ctypes.c_int32

        return fn_dir, fn_dist, fn_default
    except (OSError, AttributeError) as error:
        raise RuntimeError(
            "Required Rust extrude planner unavailable; not replayed"
        ) from error


def _fns():
    return _binding(os.environ.get("NARWHAL_PURE_CORE"))


def _vec3(values):
    return (ctypes.c_double * 3)(float(values[0]), float(values[1]), float(values[2]))


def direction_from_points(base, second):
    """Return unit direction vector from `base` to `second`, or raise ValueError."""
    a = _vec3(base)
    b = _vec3(second)
    out = (ctypes.c_double * 3)()
    rc = _fns()[0](a, b, out)
    if rc == ERR_DEGENERATE:
        raise ValueError("the two direction points coincide")
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion direction input ({rc})")
    return (float(out[0]), float(out[1]), float(out[2]))


def default_direction(normal, cplane_z):
    """`normal` turned to the positive `cplane_z` side, or `cplane_z` when it is None."""
    out = (ctypes.c_double * 3)()
    rc = _fns()[2](None if normal is None else _vec3(normal), _vec3(cplane_z), out)
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion direction input ({rc})")
    return (float(out[0]), float(out[1]), float(out[2]))


def signed_distance_from_base(base, point, direction):
    """Return signed projection of `point - base` along `direction`."""
    b = _vec3(base)
    p = _vec3(point)
    d = _vec3(direction)
    out = ctypes.c_double(0.0)
    rc = _fns()[1](b, p, d, ctypes.byref(out))
    if rc == ERR_DEGENERATE:
        raise ValueError("the extrusion direction is zero")
    if rc != ERR_OK:
        raise ValueError(f"invalid extrusion distance input ({rc})")
    return float(out.value)
