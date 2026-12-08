"""Required Rust adapter for Line Normal, Extension, PointOnCurve, and 2Curves solvers.

All geometric computation runs in ``native/pure_core/src/line_modes.rs`` through its
caller-owned C ABI. There is no Python solver fallback: a missing library or export
fails explicitly with ``NativeLineModesError``.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_D = ctypes.POINTER(ctypes.c_double)

OK = 0
ERR_NULL = -1
ERR_INPUT = -2
ERR_DEGENERATE = 1
ERR_ZERO_LENGTH = 2
ERR_NO_SOLUTION = 3

CURVE_LINE = 0
CURVE_ARC = 1
CURVE_SAMPLED_OPEN = 2
CURVE_SAMPLED_CLOSED = 3

KIND_PERPENDICULAR = 0
KIND_TANGENT = 1

_SAMPLED_SEGMENTS = 128


class NativeLineModesError(RuntimeError):
    """Raised when the required native pure_core line_modes ABI is unavailable or rejects inputs."""


_binding = None
_loaded = False
_lock = threading.Lock()


def _library_path() -> Path:
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    if explicit:
        return Path(explicit).expanduser()
    name = (
        "narwhal_pure_core.dll"
        if sys.platform == "win32"
        else "libnarwhal_pure_core.dylib"
        if sys.platform == "darwin"
        else "libnarwhal_pure_core.so"
    )
    return Path(__file__).resolve().parent / "native" / name


def _load_binding():
    path = _library_path()
    try:
        lib = ctypes.CDLL(str(path))
    except OSError as exc:
        raise NativeLineModesError(
            f"native pure_core library could not be loaded from {path}: {exc}"
        ) from exc
    try:
        abi = lib.narwhal_pure_core_abi_version
        abi.argtypes, abi.restype = [], ctypes.c_uint32
        cap = lib.narwhal_pure_core_line_modes_v1_capability
        cap.argtypes, cap.restype = [], ctypes.c_uint32
        if abi() != 1 or cap() != 1:
            raise NativeLineModesError("native pure_core line_modes v1 ABI version mismatch")

        fn_normal = lib.narwhal_pure_core_line_mode_normal_v1
        fn_normal.argtypes = [ctypes.c_uint32, _D, _D, _D, _D, _D]
        fn_normal.restype = ctypes.c_int32

        fn_ext = lib.narwhal_pure_core_line_mode_extension_v1
        fn_ext.argtypes = [_D, _D, _D, _D, _D, _D]
        fn_ext.restype = ctypes.c_int32

        fn_proj = lib.narwhal_pure_core_line_project_end_v1
        fn_proj.argtypes = [_D, _D, _D, ctypes.c_uint32, ctypes.c_uint32, _D]
        fn_proj.restype = ctypes.c_int32

        fn_poc = lib.narwhal_pure_core_line_mode_point_on_curve_v1
        fn_poc.argtypes = [
            ctypes.c_uint32, _D, _D, _D, _D, _D, _D,
            ctypes.c_uint32, ctypes.c_uint32, _D,
        ]
        fn_poc.restype = ctypes.c_int32

        fn_2c = lib.narwhal_pure_core_line_mode_2curves_v1
        fn_2c.argtypes = [
            ctypes.c_uint32,
            ctypes.c_uint32, _D, ctypes.c_size_t,
            ctypes.c_uint32, _D, ctypes.c_size_t,
            _D, _D, _D, ctypes.c_uint32, _D,
        ]
        fn_2c.restype = ctypes.c_int32
    except AttributeError as exc:
        raise NativeLineModesError(
            f"native pure_core library at {path} is missing line_modes v1 exports: {exc}"
        ) from exc
    return {
        "normal": fn_normal,
        "extension": fn_ext,
        "project_end": fn_proj,
        "point_on_curve": fn_poc,
        "two_curves": fn_2c,
    }


def binding():
    """Return the bound C ABI entry points, loading the library once per process."""
    global _binding, _loaded
    if _loaded:
        return _binding
    with _lock:
        if _loaded:
            return _binding
        _binding = _load_binding()
        _loaded = True
        return _binding


def reload_binding():
    """Reload the native library binding (for tests and qualification)."""
    global _binding, _loaded
    with _lock:
        _loaded = False
        _binding = None
    return binding()


def _vec3(v):
    return (ctypes.c_double * 3)(float(v[0]), float(v[1]), float(v[2]))


def _xyz(p):
    return (float(p.X), float(p.Y), float(p.Z))


def solve_normal(
    is_surface: bool,
    primary_vec,
    cplane_normal,
    cplane_xaxis,
    curvature_vec=(0.0, 0.0, 0.0),
):
    """Return the unit normal direction `(dx, dy, dz)`, or ``None`` if degenerate."""
    fn = binding()["normal"]
    out = (ctypes.c_double * 3)()
    rc = fn(
        1 if is_surface else 0,
        _vec3(primary_vec),
        _vec3(cplane_normal),
        _vec3(cplane_xaxis),
        _vec3(curvature_vec),
        out,
    )
    if rc == OK:
        return (out[0], out[1], out[2])
    if rc == ERR_DEGENERATE:
        return None
    raise NativeLineModesError(f"line_mode_normal_v1 failed with status {rc}")


def solve_extension(pick, start_pt, start_tan, end_pt, end_tan):
    """Return `(origin, unit_outward_dir)` for `Line Extension`, or ``None`` if degenerate."""
    fn = binding()["extension"]
    out = (ctypes.c_double * 6)()
    rc = fn(
        _vec3(pick),
        _vec3(start_pt),
        _vec3(start_tan),
        _vec3(end_pt),
        _vec3(end_tan),
        out,
    )
    if rc == OK:
        return (out[0], out[1], out[2]), (out[3], out[4], out[5])
    if rc == ERR_DEGENERATE:
        return None
    raise NativeLineModesError(f"line_mode_extension_v1 failed with status {rc}")


def project_end(origin, direction, end_input, *, is_point: bool, both_sides: bool = False):
    """Return `(p1, p2)`, or ``'zero'`` / ``'degenerate'`` for geometric refusals."""
    fn = binding()["project_end"]
    end_arr = _vec3(end_input) if is_point else _vec3((float(end_input), 0.0, 0.0))
    out = (ctypes.c_double * 6)()
    rc = fn(
        _vec3(origin),
        _vec3(direction),
        end_arr,
        1 if is_point else 0,
        1 if both_sides else 0,
        out,
    )
    if rc == OK:
        return (out[0], out[1], out[2]), (out[3], out[4], out[5])
    if rc == ERR_ZERO_LENGTH:
        return "zero"
    if rc == ERR_DEGENERATE:
        return "degenerate"
    raise NativeLineModesError(f"line_project_end_v1 failed with status {rc}")


def solve_point_on_curve(
    kind: int,
    origin,
    tangent,
    cplane_normal,
    cplane_xaxis,
    curvature_vec,
    end_input,
    *,
    is_point: bool,
    both_sides: bool = False,
):
    """Return `(p1, p2)`, or ``'zero'`` / ``'degenerate'`` for `PointOnCurve`."""
    fn = binding()["point_on_curve"]
    end_arr = _vec3(end_input) if is_point else _vec3((float(end_input), 0.0, 0.0))
    out = (ctypes.c_double * 6)()
    rc = fn(
        int(kind),
        _vec3(origin),
        _vec3(tangent),
        _vec3(cplane_normal),
        _vec3(cplane_xaxis),
        _vec3(curvature_vec),
        end_arr,
        1 if is_point else 0,
        1 if both_sides else 0,
        out,
    )
    if rc == OK:
        return (out[0], out[1], out[2]), (out[3], out[4], out[5])
    if rc == ERR_ZERO_LENGTH:
        return "zero"
    if rc == ERR_DEGENERATE:
        return "degenerate"
    raise NativeLineModesError(f"line_mode_point_on_curve_v1 failed with status {rc}")


def _unwrap_try(res):
    if res is None:
        return None
    if isinstance(res, tuple):
        return res[1] if len(res) >= 2 and res[0] else None
    return res if getattr(res, "IsValid", True) else None


def pack_curve(curve):
    """Pack a curve into `(kind, list[float])` for `solve_2curves`.

    Analytic lines and circles/arcs are passed in exact closed form; general curves
    are sampled with exact positions and unit tangents for Rust's C1 cubic Hermite solver.
    """
    try:
        circ = _unwrap_try(curve.TryGetCircle())
        if circ is not None:
            c = _xyz(circ.Center)
            pl = circ.Plane
            xa, ya = _xyz(pl.XAxis), _xyz(pl.YAxis)
            return CURVE_ARC, [
                c[0], c[1], c[2],
                xa[0], xa[1], xa[2],
                ya[0], ya[1], ya[2],
                float(circ.Radius),
                0.0,
                math.tau,
                1.0,
            ]
    except Exception:  # noqa: BLE001
        pass

    try:
        arc = _unwrap_try(curve.TryGetArc())
        if arc is not None:
            c = _xyz(arc.Center)
            pl = arc.Plane
            xa, ya = _xyz(pl.XAxis), _xyz(pl.YAxis)
            ad = arc.AngleDomain
            a0, a1 = float(ad.T0), float(ad.T1)
            if a1 > a0:
                return CURVE_ARC, [
                    c[0], c[1], c[2],
                    xa[0], xa[1], xa[2],
                    ya[0], ya[1], ya[2],
                    float(arc.Radius),
                    a0,
                    a1,
                    1.0 if bool(getattr(curve, "IsClosed", False)) else 0.0,
                ]
    except Exception:  # noqa: BLE001
        pass

    is_linear = False
    try:
        is_linear = bool(curve.IsLinear())
    except Exception:  # noqa: BLE001
        is_linear = type(curve).__name__ == "LineCurve"
    if is_linear:
        p0 = _xyz(curve.PointAtStart)
        p1 = _xyz(curve.PointAtEnd)
        return CURVE_LINE, [p0[0], p0[1], p0[2], p1[0], p1[1], p1[2]]

    dom = curve.Domain
    t0, t1 = float(dom.T0), float(dom.T1)
    if not (math.isfinite(t0) and math.isfinite(t1) and t1 > t0):
        raise ValueError("curve has a degenerate domain")
    n = _SAMPLED_SEGMENTS
    pts = []
    tans = []
    for i in range(n + 1):
        t = t0 + (t1 - t0) * i / n
        pts.append(_xyz(curve.PointAt(t)))
        tan = None
        try:
            tv = _xyz(curve.TangentAt(t))
            if math.sqrt(tv[0] * tv[0] + tv[1] * tv[1] + tv[2] * tv[2]) > 1e-12:
                tan = tv
        except Exception:  # noqa: BLE001
            tan = None
        tans.append(tan)
    data = []
    for i in range(n + 1):
        p = pts[i]
        tan = tans[i]
        if tan is None:
            p_prev = pts[max(0, i - 1)]
            p_next = pts[min(n, i + 1)]
            d = (p_next[0] - p_prev[0], p_next[1] - p_prev[1], p_next[2] - p_prev[2])
            if math.sqrt(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]) <= 1e-12:
                raise ValueError("curve has a degenerate tangent")
            tan = d
        data.extend((p[0], p[1], p[2], tan[0], tan[1], tan[2]))
    kind = CURVE_SAMPLED_CLOSED if bool(getattr(curve, "IsClosed", False)) else CURVE_SAMPLED_OPEN
    return kind, data


def solve_2curves(
    kind: int,
    c1_desc,
    c2_desc,
    pick1,
    pick2,
    cplane_normal,
    *,
    both_sides: bool = False,
):
    """Return `(p1, p2)` for `Line Perpendicular/Tangent -> 2Curves`, or ``None`` if no solution."""
    fn = binding()["two_curves"]
    c1_kind, c1_vals = c1_desc
    c2_kind, c2_vals = c2_desc
    c1_arr = (ctypes.c_double * len(c1_vals))(*c1_vals)
    c2_arr = (ctypes.c_double * len(c2_vals))(*c2_vals)
    out = (ctypes.c_double * 6)()
    rc = fn(
        int(kind),
        int(c1_kind),
        c1_arr,
        len(c1_vals),
        int(c2_kind),
        c2_arr,
        len(c2_vals),
        _vec3(pick1),
        _vec3(pick2),
        _vec3(cplane_normal),
        1 if both_sides else 0,
        out,
    )
    if rc == OK:
        return (out[0], out[1], out[2]), (out[3], out[4], out[5])
    if rc in (ERR_NO_SOLUTION, ERR_DEGENERATE, ERR_ZERO_LENGTH):
        return None
    raise NativeLineModesError(f"line_mode_2curves_v1 failed with status {rc}")
