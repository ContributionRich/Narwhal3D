"""Required ctypes adapter for Rust CPlane frame operations in ``native/pure_core``.

No Python geometry-frame fallback exists when the native library or export is
unavailable: callers receive an explicit ``RuntimeError`` or ``ValueError``.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_CPLANE_ABI_VERSION = 1
_FRAME_LEN = 9

OK = 0
ERR_SHORT = 1
ERR_ABI = -1
ERR_DEGENERATE = -2

AXIS_CODES = {"x": 0, "y": 1, "z": 2}

_DoubleP = ctypes.POINTER(ctypes.c_double)
_LIBRARY_NAME = (
    "narwhal_pure_core.dll"
    if sys.platform == "win32"
    else "libnarwhal_pure_core.dylib"
    if sys.platform == "darwin"
    else "libnarwhal_pure_core.so"
)
_PACKAGED_LIBRARY = str(Path(__file__).resolve().parent / "native" / _LIBRARY_NAME)

_lock = threading.Lock()
_cached_path: str | None = None
_cached_exports: dict[str, ctypes._CFuncPtr] | None = None


def reload_binding():
    """Clear the cached library binding so the next call requalifies the DLL/SO."""
    global _cached_path, _cached_exports
    with _lock:
        _cached_path = None
        _cached_exports = None


def _library_path() -> str:
    return os.environ.get("NARWHAL_PURE_CORE") or _PACKAGED_LIBRARY


def _load_exports():
    global _cached_path, _cached_exports
    path = _library_path()
    with _lock:
        if _cached_exports is not None and _cached_path == path:
            return _cached_exports
        try:
            lib = ctypes.CDLL(path)
            abi = lib.narwhal_pure_core_abi_version
            abi.argtypes, abi.restype = [], ctypes.c_uint32
            if abi() != _ABI_VERSION:
                raise RuntimeError(
                    f"CPlane native library {path!r} returned unsupported ABI version"
                )
            cp_abi = lib.narwhal_pure_core_cplane_abi_version
            cp_abi.argtypes, cp_abi.restype = [], ctypes.c_uint32
            if cp_abi() != _CPLANE_ABI_VERSION:
                raise RuntimeError(
                    f"CPlane native library {path!r} returned unsupported cplane ABI"
                )

            fn_3pt = lib.narwhal_pure_core_cplane_3point
            fn_3pt.argtypes = [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_3pt.restype = ctypes.c_int32

            fn_rot = lib.narwhal_pure_core_cplane_rotate
            fn_rot.argtypes = [
                _DoubleP,
                ctypes.c_uint32,
                ctypes.c_double,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_rot.restype = ctypes.c_int32

            fn_curve = lib.narwhal_pure_core_cplane_curve_perp
            fn_curve.argtypes = [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_curve.restype = ctypes.c_int32

            fn_srf = lib.narwhal_pure_core_cplane_surface_tangent
            fn_srf.argtypes = [
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                _DoubleP,
                ctypes.c_size_t,
            ]
            fn_srf.restype = ctypes.c_int32

            fn_through = lib.narwhal_pure_core_cplane_through
            fn_through.argtypes = [_DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_through.restype = ctypes.c_int32

            fn_xz = lib.narwhal_pure_core_cplane_from_xz
            fn_xz.argtypes = [_DoubleP, _DoubleP, _DoubleP, _DoubleP, ctypes.c_size_t]
            fn_xz.restype = ctypes.c_int32

            exports = {
                "3point": fn_3pt,
                "rotate": fn_rot,
                "curve_perp": fn_curve,
                "surface_tangent": fn_srf,
                "through": fn_through,
                "from_xz": fn_xz,
            }
        except (OSError, AttributeError) as exc:
            raise RuntimeError(
                f"CPlane native operations require narwhal_pure_core ({path}): {exc}"
            ) from exc
        _cached_path = path
        _cached_exports = exports
        return exports


def _vec3(values, label):
    if len(values) != 3:
        raise ValueError(f"{label} must have 3 coordinates")
    floats = [float(v) for v in values]
    if not all(math.isfinite(v) for v in floats):
        raise ValueError(f"{label} coordinates must be finite")
    return (ctypes.c_double * 3)(*floats)


def _frame9(plane):
    vals = [float(v) for v in (*plane.origin, *plane.xaxis, *plane.yaxis)]
    if len(vals) != _FRAME_LEN or not all(math.isfinite(v) for v in vals):
        raise ValueError("CPlane frame values must be 9 finite coordinates")
    return (ctypes.c_double * _FRAME_LEN)(*vals)


def _make_plane(out_buf, op_name, plane_cls=None):
    vals = [float(out_buf[i]) for i in range(_FRAME_LEN)]
    if not all(math.isfinite(v) for v in vals):
        raise RuntimeError(f"CPlane native {op_name} returned non-finite coordinates")
    if plane_cls is None:
        from . import cplane

        plane_cls = cplane.CPlane
    return plane_cls(tuple(vals[0:3]), tuple(vals[3:6]), tuple(vals[6:9]))


def _check_status(code, op_name, detail):
    if code == OK:
        return
    if code == ERR_DEGENERATE:
        raise ValueError(f"CPlane {op_name}: {detail}")
    if code == ERR_SHORT:
        raise RuntimeError(f"CPlane native {op_name} output buffer too short")
    raise ValueError(f"CPlane {op_name} rejected invalid input (code {code})")


def cplane_from_3point(p1, p2, p3, *, plane_cls=None):
    """Build a CPlane from origin `p1`, X-direction point `p2`, and plane point `p3`."""
    fn = _load_exports()["3point"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(_vec3(p1, "p1"), _vec3(p2, "p2"), _vec3(p3, "p3"), out, _FRAME_LEN)
    _check_status(rc, "3Point", "points must be distinct and non-collinear")
    return _make_plane(out, "3Point", plane_cls=plane_cls)


def cplane_rotate(plane, axis_name, angle_deg, *, plane_cls=None):
    """Rotate `plane` around its X, Y, or Z axis by `angle_deg` degrees."""
    key = str(axis_name or "").strip().lower()
    if key not in AXIS_CODES:
        raise ValueError(f"CPlane Rotate: axis must be X, Y, or Z (got {axis_name!r})")
    angle = float(angle_deg)
    if not math.isfinite(angle):
        raise ValueError("CPlane Rotate: angle must be finite")
    fn = _load_exports()["rotate"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(_frame9(plane), AXIS_CODES[key], angle, out, _FRAME_LEN)
    _check_status(rc, "Rotate", "degenerate CPlane frame or angle")
    return _make_plane(out, "Rotate", plane_cls=plane_cls)


def cplane_curve_perp(point, tangent, hint_x=(1.0, 0.0, 0.0), *, plane_cls=None):
    """Build a CPlane at `point` perpendicular to `tangent`."""
    fn = _load_exports()["curve_perp"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _vec3(point, "point"),
        _vec3(tangent, "tangent"),
        _vec3(hint_x, "hint_x"),
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Curve", "curve tangent is zero-length at the chosen point")
    return _make_plane(out, "Curve", plane_cls=plane_cls)


def cplane_surface_tangent(point, du, dv, normal, *, plane_cls=None):
    """Build a CPlane at `point` tangent to a surface with derivatives `du`, `dv` and `normal`."""
    fn = _load_exports()["surface_tangent"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _vec3(point, "point"),
        _vec3(du, "du"),
        _vec3(dv, "dv"),
        _vec3(normal, "normal"),
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Surface", "surface normal/derivatives are degenerate at the chosen point")
    return _make_plane(out, "Surface", plane_cls=plane_cls)


def cplane_through(plane, point, *, plane_cls=None):
    """Move `plane` along its normal so it passes through `point`."""
    fn = _load_exports()["through"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(_frame9(plane), _vec3(point, "point"), out, _FRAME_LEN)
    _check_status(rc, "Through", "invalid CPlane frame or target point")
    return _make_plane(out, "Through", plane_cls=plane_cls)


def cplane_from_xz(origin, x_hint, z_axis, *, plane_cls=None):
    """Build a right-handed CPlane from `origin`, `x_hint`, and `z_axis`."""
    fn = _load_exports()["from_xz"]
    out = (ctypes.c_double * _FRAME_LEN)()
    rc = fn(
        _vec3(origin, "origin"),
        _vec3(x_hint, "x_hint"),
        _vec3(z_axis, "z_axis"),
        out,
        _FRAME_LEN,
    )
    _check_status(rc, "Object", "degenerate plane normal or axes")
    return _make_plane(out, "Object", plane_cls=plane_cls)
