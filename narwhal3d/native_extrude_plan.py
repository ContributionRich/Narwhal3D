"""Required Rust ctypes adapter for ExtrudeCrv / ExtrudeSrf option planning.

Rust (`native/pure_core/src/extrude_plan.rs`) owns:
- two-point Direction normalization;
- SetBasePoint signed projection distance;
- ToBoundary over-extrusion span planning;
- SplitAtTangents NURBS knot-split selection.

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
ERR_SHORT_BUFFER = -2
ERR_BOTH_SIDES = -3
ERR_DEGENERATE = -4


@lru_cache(maxsize=4)
def _binding(path):
    suffix = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.dylib"
        if sys.platform == "darwin"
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
        u32_p = ctypes.POINTER(ctypes.c_uint32)
        size_p = ctypes.POINTER(ctypes.c_size_t)

        fn_dir = lib.narwhal_pure_core_extrude_direction_v1
        fn_dir.argtypes = [f64_p, f64_p, f64_p]
        fn_dir.restype = ctypes.c_int32

        fn_dist = lib.narwhal_pure_core_extrude_signed_distance_v1
        fn_dist.argtypes = [f64_p, f64_p, f64_p, f64_p]
        fn_dist.restype = ctypes.c_int32

        fn_span = lib.narwhal_pure_core_extrude_boundary_span_v1
        fn_span.argtypes = [f64_p, f64_p, f64_p, ctypes.c_uint32, f64_p]
        fn_span.restype = ctypes.c_int32

        fn_knots = lib.narwhal_pure_core_extrude_split_knots_v1
        fn_knots.argtypes = [
            ctypes.c_size_t,
            ctypes.c_double,
            ctypes.c_double,
            f64_p,
            u32_p,
            f64_p,
            f64_p,
            ctypes.c_size_t,
            ctypes.c_double,
            ctypes.c_uint32,
            f64_p,
            ctypes.c_size_t,
            size_p,
        ]
        fn_knots.restype = ctypes.c_int32

        return fn_dir, fn_dist, fn_span, fn_knots
    except (OSError, AttributeError) as error:
        raise RuntimeError(
            "Required Rust extrude planner unavailable; not replayed"
        ) from error


def _fns():
    return _binding(os.environ.get("NARWHAL_PURE_CORE"))


def _vec3(values):
    return (ctypes.c_double * 3)(float(values[0]), float(values[1]), float(values[2]))


def _bounds6(bbox):
    lo, hi = bbox
    return (ctypes.c_double * 6)(
        float(lo[0]), float(lo[1]), float(lo[2]),
        float(hi[0]), float(hi[1]), float(hi[2]),
    )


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


def boundary_over_extrude_span(source_bbox, boundary_bbox, direction, both=False):
    """Plan over-extrusion span `(sign, signed_over_distance, bnd_min_t, bnd_max_t)`."""
    src = _bounds6(source_bbox)
    bnd = _bounds6(boundary_bbox)
    d = _vec3(direction)
    out = (ctypes.c_double * 4)()
    rc = _fns()[2](src, bnd, d, 1 if both else 0, out)
    if rc == ERR_BOTH_SIDES:
        raise ValueError("ToBoundary cannot be combined with BothSides")
    if rc == ERR_DEGENERATE:
        raise ValueError("the boundary lies in the source plane or has zero span")
    if rc != ERR_OK:
        raise ValueError(f"invalid boundary extrusion span input ({rc})")
    return (float(out[0]), float(out[1]), float(out[2]), float(out[3]))


def select_tangent_split_knots(
    degree,
    t0,
    t1,
    knots,
    mults,
    left_tangents,
    right_tangents,
    angle_tol,
    split_at_tangents=False,
):
    """Select interior NURBS knot parameters for kink and optional tangent splits."""
    n = len(knots)
    if n == 0:
        return []
    k_arr = (ctypes.c_double * n)(*(float(v) for v in knots))
    m_arr = (ctypes.c_uint32 * n)(*(int(v) for v in mults))
    l_flat = [float(c) for vec in left_tangents for c in vec]
    r_flat = [float(c) for vec in right_tangents for c in vec]
    l_arr = (ctypes.c_double * (3 * n))(*l_flat)
    r_arr = (ctypes.c_double * (3 * n))(*r_flat)

    out_len = ctypes.c_size_t(0)
    cap = n
    out_arr = (ctypes.c_double * cap)()
    fn = _fns()[3]
    rc = fn(
        int(degree),
        float(t0),
        float(t1),
        k_arr,
        m_arr,
        l_arr,
        r_arr,
        n,
        float(angle_tol),
        1 if split_at_tangents else 0,
        out_arr,
        cap,
        ctypes.byref(out_len),
    )
    if rc == ERR_SHORT_BUFFER:
        cap = int(out_len.value)
        out_arr = (ctypes.c_double * cap)()
        rc = fn(
            int(degree),
            float(t0),
            float(t1),
            k_arr,
            m_arr,
            l_arr,
            r_arr,
            n,
            float(angle_tol),
            1 if split_at_tangents else 0,
            out_arr,
            cap,
            ctypes.byref(out_len),
        )
    if rc != ERR_OK:
        raise ValueError(f"invalid tangent split knot input ({rc})")
    return [float(out_arr[i]) for i in range(int(out_len.value))]
