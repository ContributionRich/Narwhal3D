"""Required Rust-backed 3D primitive construction-mode solvers.

Python owns only command prompting, exact OCCT/rhino3dm solid creation, and
marshalling fixed-width buffers via ctypes to ``narwhal_pure_core``. No Python
geometry solver fallback exists: a missing, stale, or incompatible native
library raises :class:`NativePrimitiveModesError`.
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

try:
    from . import cplane
except ImportError:  # standalone module loading in focused suites
    import cplane

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_FRAME_LEN = 13
_RECT_CORNERS_LEN = 12
_MAX_FIT_POINTS = 1_000_000

_OK = 0
_ERR_SHORT = 1
_ERR_INVALID = -1
_ERR_DEGENERATE = -2
_ERR_DEGENERATE_SIDE = -3

_DOUBLE_P = ctypes.POINTER(ctypes.c_double)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativePrimitiveModesError(RuntimeError):
    """Required native primitive-mode solver is missing, stale, or invalid."""


class PrimitiveFrame(NamedTuple):
    """Solved center, positive radius, and right-handed orthonormal frame."""

    center: tuple[float, float, float]
    radius: float
    xaxis: tuple[float, float, float]
    yaxis: tuple[float, float, float]
    zaxis: tuple[float, float, float]

    def to_cplane(self):
        return cplane.CPlane(self.center, self.xaxis, self.yaxis)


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
        raise NativePrimitiveModesError(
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
                raise NativePrimitiveModesError(
                    f"primitive modes native ABI mismatch: {path}"
                )

            fn_2pt = lib.narwhal_pure_core_primitive_2point_v1
            fn_2pt.argtypes = [
                _DOUBLE_P, _DOUBLE_P, _DOUBLE_P, _DOUBLE_P,
                _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_2pt.restype = ctypes.c_int32

            fn_3pt = lib.narwhal_pure_core_primitive_3point_v1
            fn_3pt.argtypes = [
                _DOUBLE_P, _DOUBLE_P, _DOUBLE_P,
                _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_3pt.restype = ctypes.c_int32

            fn_vert = lib.narwhal_pure_core_primitive_vertical_v1
            fn_vert.argtypes = [
                _DOUBLE_P, _DOUBLE_P, _DOUBLE_P, ctypes.c_double,
                _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_vert.restype = ctypes.c_int32

            fn_orient = lib.narwhal_pure_core_primitive_orientation_v1
            fn_orient.argtypes = [
                _DOUBLE_P, _DOUBLE_P, ctypes.c_double, _DOUBLE_P, _DOUBLE_P,
                _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_orient.restype = ctypes.c_int32

            fn_around = lib.narwhal_pure_core_primitive_around_curve_v1
            fn_around.argtypes = [
                _DOUBLE_P, _DOUBLE_P, ctypes.c_double, _DOUBLE_P,
                _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_around.restype = ctypes.c_int32

            fn_fit_sphere = lib.narwhal_pure_core_primitive_fit_sphere_v1
            fn_fit_sphere.argtypes = [
                _DOUBLE_P, ctypes.c_size_t, _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_fit_sphere.restype = ctypes.c_int32

            fn_fit_circle = lib.narwhal_pure_core_primitive_fit_circle_v1
            fn_fit_circle.argtypes = [
                _DOUBLE_P, ctypes.c_size_t, _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_fit_circle.restype = ctypes.c_int32

            fn_rect_mid = lib.narwhal_pure_core_rect_edge_midpoint_v1
            fn_rect_mid.argtypes = [
                _DOUBLE_P, _DOUBLE_P, _DOUBLE_P, _DOUBLE_P, _DOUBLE_P,
                _DOUBLE_P, ctypes.c_size_t,
            ]
            fn_rect_mid.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativePrimitiveModesError(
                f"required primitive modes native library missing or stale: {path}: {exc}"
            ) from exc

        fns = {
            "2point": fn_2pt,
            "3point": fn_3pt,
            "vertical": fn_vert,
            "orientation": fn_orient,
            "around_curve": fn_around,
            "fit_sphere": fn_fit_sphere,
            "fit_circle": fn_fit_circle,
            "rect_edge_midpoint": fn_rect_mid,
        }
        _cache = (signature, fns, lib)
        return fns


def _pack_vec3(vec, label: str):
    try:
        seq = tuple(vec)
    except TypeError as exc:
        raise ValueError(f"{label} must be a 3D point or vector") from exc
    if len(seq) != 3:
        raise ValueError(f"{label} must have exactly 3 coordinates")
    vals = []
    for coord in seq:
        if isinstance(coord, bool):
            raise ValueError(f"{label} coordinates must be finite numbers")
        fval = float(coord)
        if not math.isfinite(fval):
            raise ValueError(f"{label} coordinates must be finite numbers")
        vals.append(fval)
    return (ctypes.c_double * 3)(*vals)


def _pack_points(points):
    flat = array.array("d")
    count = 0
    for pt in points:
        count += 1
        if count > _MAX_FIT_POINTS:
            raise ValueError(f"FitPoints exceeds maximum of {_MAX_FIT_POINTS} points")
        seq = tuple(pt)
        if len(seq) != 3:
            raise ValueError("FitPoints requires 3D points")
        for coord in seq:
            if isinstance(coord, bool):
                raise ValueError("FitPoints coordinates must be finite numbers")
            fval = float(coord)
            if not math.isfinite(fval):
                raise ValueError("FitPoints coordinates must be finite numbers")
            flat.append(fval)
    if count == 0:
        return flat, None, 0
    view = (ctypes.c_double * len(flat)).from_buffer(flat)
    return flat, view, count


def _alloc_out():
    return (ctypes.c_double * _FRAME_LEN)(*([math.nan] * _FRAME_LEN))


def _decode_frame(rc: int, out, degenerate_msg: str) -> PrimitiveFrame:
    global _native_calls
    if rc == _ERR_DEGENERATE:
        raise ValueError(degenerate_msg)
    if rc == _ERR_SHORT:
        raise NativePrimitiveModesError("primitive modes output buffer too short")
    if rc != _OK:
        raise NativePrimitiveModesError(f"primitive modes native solver returned error code {rc}")
    vals = tuple(float(out[i]) for i in range(_FRAME_LEN))
    if not all(math.isfinite(v) for v in vals) or vals[3] <= 0.0:
        raise NativePrimitiveModesError("primitive modes native solver returned invalid frame")
    _native_calls += 1
    return PrimitiveFrame(
        center=(vals[0], vals[1], vals[2]),
        radius=vals[3],
        xaxis=(vals[4], vals[5], vals[6]),
        yaxis=(vals[7], vals[8], vals[9]),
        zaxis=(vals[10], vals[11], vals[12]),
    )


def solve_2point(p1, p2, plane_xaxis, plane_yaxis) -> PrimitiveFrame:
    fns = _binding()
    a1 = _pack_vec3(p1, "first point")
    a2 = _pack_vec3(p2, "second point")
    ax = _pack_vec3(plane_xaxis, "plane xaxis")
    ay = _pack_vec3(plane_yaxis, "plane yaxis")
    out = _alloc_out()
    rc = fns["2point"](a1, a2, ax, ay, out, _FRAME_LEN)
    return _decode_frame(rc, out, "the two ends of the diameter are the same point")


def solve_3point(p1, p2, p3) -> PrimitiveFrame:
    fns = _binding()
    a1 = _pack_vec3(p1, "first point")
    a2 = _pack_vec3(p2, "second point")
    a3 = _pack_vec3(p3, "third point")
    out = _alloc_out()
    rc = fns["3point"](a1, a2, a3, out, _FRAME_LEN)
    return _decode_frame(
        rc, out, "the three points are in a line, so no circle passes through them"
    )


def solve_vertical(center, pick, plane_zaxis, locked_radius: float = 0.0) -> PrimitiveFrame:
    fns = _binding()
    ac = _pack_vec3(center, "center")
    ap = _pack_vec3(pick, "pick")
    az = _pack_vec3(plane_zaxis, "plane zaxis")
    if isinstance(locked_radius, bool):
        raise ValueError("locked_radius must be a finite non-negative number")
    lr = float(locked_radius)
    if not math.isfinite(lr) or lr < 0.0:
        raise ValueError("locked_radius must be a finite non-negative number")
    out = _alloc_out()
    rc = fns["vertical"](ac, ap, az, lr, out, _FRAME_LEN)
    return _decode_frame(
        rc, out, "pick away from the centre to set the vertical base direction"
    )


def solve_orientation(center, axis_point, radius: float, fallback_x, fallback_y) -> PrimitiveFrame:
    fns = _binding()
    ac = _pack_vec3(center, "center")
    aa = _pack_vec3(axis_point, "axis point")
    fx = _pack_vec3(fallback_x, "fallback xaxis")
    fy = _pack_vec3(fallback_y, "fallback yaxis")
    if isinstance(radius, bool):
        raise ValueError("radius must be a finite positive number")
    r = float(radius)
    if not math.isfinite(r):
        raise ValueError("radius must be a finite positive number")
    out = _alloc_out()
    rc = fns["orientation"](ac, aa, r, fx, fy, out, _FRAME_LEN)
    return _decode_frame(rc, out, "axis direction and radius must be non-zero")


def solve_around_curve(point_on_curve, tangent, radius: float, ref_up) -> PrimitiveFrame:
    fns = _binding()
    ap = _pack_vec3(point_on_curve, "point on curve")
    at = _pack_vec3(tangent, "curve tangent")
    au = _pack_vec3(ref_up, "reference up")
    if isinstance(radius, bool):
        raise ValueError("radius must be a finite positive number")
    r = float(radius)
    if not math.isfinite(r):
        raise ValueError("radius must be a finite positive number")
    out = _alloc_out()
    rc = fns["around_curve"](ap, at, r, au, out, _FRAME_LEN)
    return _decode_frame(rc, out, "curve tangent and radius must be non-zero")


def solve_fit_sphere(points) -> PrimitiveFrame:
    fns = _binding()
    _buf, view, count = _pack_points(points)
    out = _alloc_out()
    rc = fns["fit_sphere"](view, count, out, _FRAME_LEN)
    return _decode_frame(
        rc, out, "FitPoints for Sphere requires at least 4 non-coplanar points"
    )


def solve_fit_circle(points) -> PrimitiveFrame:
    fns = _binding()
    _buf, view, count = _pack_points(points)
    out = _alloc_out()
    rc = fns["fit_circle"](view, count, out, _FRAME_LEN)
    return _decode_frame(
        rc, out, "FitPoints requires at least 3 non-collinear points"
    )


def solve_rect_edge_midpoint(
    midpoint, edge_end, side_point, plane_xaxis, plane_yaxis
) -> tuple[
    tuple[float, float, float],
    tuple[float, float, float],
    tuple[float, float, float],
    tuple[float, float, float],
]:
    """Solve `Rectangle`/`Plane` `EdgeMidpoint` corners via Rust (fail-closed)."""
    global _native_calls
    fns = _binding()
    am = _pack_vec3(midpoint, "midpoint")
    ae = _pack_vec3(edge_end, "edge end")
    as_ = _pack_vec3(side_point, "side point")
    ax = _pack_vec3(plane_xaxis, "plane xaxis")
    ay = _pack_vec3(plane_yaxis, "plane yaxis")
    out = (ctypes.c_double * _RECT_CORNERS_LEN)(*([math.nan] * _RECT_CORNERS_LEN))
    rc = fns["rect_edge_midpoint"](am, ae, as_, ax, ay, out, _RECT_CORNERS_LEN)
    if rc == _ERR_DEGENERATE:
        raise ValueError("EdgeMidpoint: the midpoint and edge end must differ")
    if rc == _ERR_DEGENERATE_SIDE:
        raise ValueError("EdgeMidpoint: the side point lies on the edge line")
    if rc == _ERR_SHORT:
        raise NativePrimitiveModesError("rect edge midpoint output buffer too short")
    if rc != _OK:
        raise NativePrimitiveModesError(
            f"rect edge midpoint native solver returned error code {rc}"
        )
    vals = tuple(float(out[i]) for i in range(_RECT_CORNERS_LEN))
    if not all(math.isfinite(v) for v in vals):
        raise NativePrimitiveModesError("rect edge midpoint native solver returned non-finite corners")
    _native_calls += 1
    return (
        (vals[0], vals[1], vals[2]),
        (vals[3], vals[4], vals[5]),
        (vals[6], vals[7], vals[8]),
        (vals[9], vals[10], vals[11]),
    )
