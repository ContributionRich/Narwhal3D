"""Required Rust ctypes adapter for ExtrudeCrv / ExtrudeSrf option planning.

Rust (`native/pure_core/src/extrude_plan.rs` and `tangent_joins.rs`) owns:
- two-point Direction normalization;
- the default direction (plane normal facing the CPlane, else the CPlane's z);
- SetBasePoint signed projection distance;
- polycurve tangent-join classification and split-index planning.

Python here is strictly ctypes FFI marshalling; there is no Python fallback.
"""
from __future__ import annotations

import ctypes
from functools import lru_cache
import math
import os
from pathlib import Path
import sys

ERR_OK = 0
ERR_SHORT = 1
ERR_BAD_ANGLE = 2
ERR_INVALID = -1
ERR_DEGENERATE = -4

_MAX_TANGENT_JOINS = 20_000
_SENTINEL_U8 = 0xA5
_SENTINEL_U32 = 0xDEAD_BEEF
_SENTINEL_LEN = 0xCAFE_BABE


def _library_path(path):
    suffix = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.so"
    )
    if path == "":
        raise RuntimeError(
            "NARWHAL_PURE_CORE is set to an empty string; refusing to fall back"
        )
    return Path(path).expanduser() if path else Path(__file__).parent / "native" / suffix


@lru_cache(maxsize=4)
def _binding(path):
    library_path = _library_path(path)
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


@lru_cache(maxsize=4)
def _tangent_binding(path):
    library_path = _library_path(path)
    try:
        lib = ctypes.CDLL(str(library_path))
        core_abi = lib.narwhal_pure_core_abi_version
        core_abi.argtypes, core_abi.restype = [], ctypes.c_uint32
        tj_abi = lib.narwhal_pure_core_tangent_joins_abi
        tj_abi.argtypes, tj_abi.restype = [], ctypes.c_uint32
        if core_abi() != 1 or tj_abi() != 1:
            raise RuntimeError("Required Rust tangent-join planner ABI is stale; not replayed")

        f64_p = ctypes.POINTER(ctypes.c_double)
        u32_p = ctypes.POINTER(ctypes.c_uint32)
        u8_p = ctypes.POINTER(ctypes.c_uint8)
        size_p = ctypes.POINTER(ctypes.c_size_t)

        fn_splits = lib.narwhal_pure_core_plan_tangent_splits_v1
        fn_splits.argtypes = [
            f64_p,
            ctypes.c_size_t,
            ctypes.c_double,
            ctypes.c_uint8,
            u32_p,
            ctypes.c_size_t,
            size_p,
        ]
        fn_splits.restype = ctypes.c_int32

        fn_classify = lib.narwhal_pure_core_classify_tangent_joins_v1
        fn_classify.argtypes = [
            f64_p,
            ctypes.c_size_t,
            ctypes.c_double,
            u8_p,
            ctypes.c_size_t,
            size_p,
        ]
        fn_classify.restype = ctypes.c_int32

        return fn_splits, fn_classify
    except (OSError, AttributeError) as error:
        raise RuntimeError(
            "Required Rust tangent-join planner unavailable; not replayed"
        ) from error


def _fns():
    return _binding(os.environ.get("NARWHAL_PURE_CORE"))


def _tangent_fns():
    return _tangent_binding(os.environ.get("NARWHAL_PURE_CORE"))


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


def _marshal_join_tangents(join_tangents):
    pairs = list(join_tangents)
    n = len(pairs)
    if n > _MAX_TANGENT_JOINS:
        raise ValueError(f"too many profile joins ({n} > {_MAX_TANGENT_JOINS})")
    flat = []
    for t_prev, t_next in pairs:
        if len(t_prev) != 3 or len(t_next) != 3:
            raise ValueError("each join tangent pair must contain two 3D vectors")
        flat.extend(float(v) for v in t_prev)
        flat.extend(float(v) for v in t_next)
    in_buf = (ctypes.c_double * len(flat))(*flat) if flat else None
    return n, in_buf


def plan_tangent_splits(
    join_tangents,
    *,
    angle_tolerance_rad: float = math.pi / 180.0,
    split_at_tangents: bool = False,
) -> list[int]:
    """Return ascending 0-based join indices that split via Rust `narwhal_pure_core`."""
    if not isinstance(split_at_tangents, bool):
        raise ValueError("SplitAtTangents must be a boolean")
    tol_val = float(angle_tolerance_rad)
    n, in_buf = _marshal_join_tangents(join_tangents)
    fn_splits, _ = _tangent_fns()

    out_len = ctypes.c_size_t(_SENTINEL_LEN)
    rc_query = int(
        fn_splits(
            in_buf,
            n,
            tol_val,
            1 if split_at_tangents else 0,
            None,
            0,
            ctypes.byref(out_len),
        )
    )
    if rc_query == ERR_BAD_ANGLE:
        if out_len.value != _SENTINEL_LEN:
            raise RuntimeError("tangent-split error wrote out_len")
        raise ValueError("angle tolerance must be finite and in [0, pi] radians")
    if rc_query not in (ERR_OK, ERR_SHORT):
        raise RuntimeError(f"tangent-split size query failed ({rc_query})")

    count = int(out_len.value)
    if count == 0:
        return []
    out_buf = (ctypes.c_uint32 * count)(*([_SENTINEL_U32] * count))
    out_len2 = ctypes.c_size_t(_SENTINEL_LEN)
    rc = int(
        fn_splits(
            in_buf,
            n,
            tol_val,
            1 if split_at_tangents else 0,
            out_buf,
            count,
            ctypes.byref(out_len2),
        )
    )
    if rc != ERR_OK or out_len2.value != count:
        raise RuntimeError(f"tangent-split planning failed ({rc})")
    return [int(out_buf[i]) for i in range(count)]


def classify_tangent_joins(
    join_tangents,
    *,
    angle_tolerance_rad: float = math.pi / 180.0,
) -> list[bool]:
    """Classify each join via Rust `narwhal_pure_core` (`True` = tangent, `False` = corner)."""
    tol_val = float(angle_tolerance_rad)
    n, in_buf = _marshal_join_tangents(join_tangents)
    _, fn_classify = _tangent_fns()

    out_buf = (ctypes.c_uint8 * n)(*([_SENTINEL_U8] * n)) if n else None
    out_len = ctypes.c_size_t(_SENTINEL_LEN)
    rc = int(fn_classify(in_buf, n, tol_val, out_buf, n, ctypes.byref(out_len)))
    if rc == ERR_BAD_ANGLE:
        if (n and any(out_buf[i] != _SENTINEL_U8 for i in range(n))) or (
            out_len.value != _SENTINEL_LEN
        ):
            raise RuntimeError("tangent-classify error wrote output buffers")
        raise ValueError("angle tolerance must be finite and in [0, pi] radians")
    if rc != ERR_OK or out_len.value != n:
        raise RuntimeError(f"tangent-classify failed ({rc})")
    out = []
    for i in range(n):
        flag = int(out_buf[i])
        if flag not in (0, 1):
            raise RuntimeError(f"tangent-classify returned invalid flag {flag}")
        out.append(flag == 1)
    return out
