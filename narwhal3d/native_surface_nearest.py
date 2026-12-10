"""Required native surface closest-point search; Python owns SDK access and ctypes only.

`NurbsSurface` instances are sent to Rust via their openNURBS `Encode()` record
(`narwhal_pure_core_nearest_on_nurbs_surface_v1`), reusing `surface_offset.rs`'s
evaluator with zero Python callbacks. Non-NURBS SDK surfaces (`BrepFace`,
`PlaneSurface`, `RevSurface`, etc.) run the exact same Rust solver via synchronous
`PointAt(u, v)` callbacks (`narwhal_pure_core_nearest_on_surface_callbacks_v1`).

Missing, stale, or ABI-mismatched native libraries raise `NativeSurfaceNearestError`
explicitly with no Python fallback.
"""
from __future__ import annotations

import array
import base64
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
_lock = threading.Lock()
_surface_cache = None
_D = ctypes.POINTER(ctypes.c_double)
_U8 = ctypes.POINTER(ctypes.c_ubyte)
_SURFACE_CALLBACK = ctypes.CFUNCTYPE(
    ctypes.c_int32, ctypes.c_void_p, ctypes.c_double, ctypes.c_double, _D
)
_MAX_KNOTS = 100_000


class NativeSurfaceNearestError(RuntimeError):
    """Required pure-core library, ABI, or protocol failure (no Python fallback)."""


class SurfaceNearestInputError(ValueError):
    """Non-finite, malformed, or over-budget surface closest-point input."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _required_bindings():
    global _surface_cache
    key = os.environ.get(_ENV) or "<packaged>"
    if _surface_cache is not None and _surface_cache[0] == key:
        return _surface_cache[1]
    path = (
        Path(key).expanduser()
        if key != "<packaged>"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _surface_cache is not None and _surface_cache[0] == key:
            return _surface_cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != 1:
                raise NativeSurfaceNearestError(
                    "required surface nearest ABI version mismatch"
                )
            nurbs_fn = lib.narwhal_pure_core_nearest_on_nurbs_surface_v1
            nurbs_fn.argtypes = [
                ctypes.c_char_p,
                ctypes.c_size_t,
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                _D,
                ctypes.c_double,
                _D,
                _U8,
            ]
            nurbs_fn.restype = ctypes.c_int32
            cb_fn = lib.narwhal_pure_core_nearest_on_surface_callbacks_v1
            cb_fn.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                _D,
                ctypes.c_size_t,
                _D,
                ctypes.c_size_t,
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                _SURFACE_CALLBACK,
                ctypes.c_void_p,
                _D,
                ctypes.c_double,
                _D,
                _U8,
            ]
            cb_fn.restype = ctypes.c_int32
        except NativeSurfaceNearestError:
            raise
        except (OSError, AttributeError) as exc:
            raise NativeSurfaceNearestError(
                f"required surface nearest library missing or stale: {path}: {exc}"
            ) from exc
        _surface_cache = key, (nurbs_fn, cb_fn)
        return _surface_cache[1]


def _point(p):
    if hasattr(p, "X"):
        return float(p.X), float(p.Y), float(p.Z)
    return float(p[0]), float(p[1]), float(p[2])


def _is_closed(surface, direction):
    try:
        return bool(surface.IsClosed(direction))
    except Exception:  # noqa: BLE001
        return False


def _knots(surface, attr):
    knotlist = getattr(surface, attr, None)
    if knotlist is None:
        return ()
    try:
        raw = knotlist.ToList() if hasattr(knotlist, "ToList") else knotlist
        out = []
        for k in raw:
            if len(out) >= _MAX_KNOTS:
                raise SurfaceNearestInputError("surface nearest knot limit exceeded")
            out.append(float(k))
        return out
    except SurfaceNearestInputError:
        raise
    except Exception:  # noqa: BLE001
        return ()


def _decode_result(code, out, flags):
    if code == -2:
        raise SurfaceNearestInputError(
            "native surface nearest refused non-finite, malformed, or over-budget input"
        )
    if code != 0:
        raise NativeSurfaceNearestError(
            f"native surface nearest protocol status {code}"
        )
    if not all(map(math.isfinite, out)) or flags[0] not in (0, 1) or flags[1] not in (0, 1):
        raise NativeSurfaceNearestError(
            "native surface nearest returned invalid result protocol"
        )
    return (
        out[0],
        out[1],
        (out[2], out[3], out[4]),
        out[5],
        bool(flags[0]),
        bool(flags[1]),
    )


def _encoded_record(surface):
    encode = getattr(surface, "Encode", None)
    if not callable(encode):
        return None
    try:
        payload = encode()
        if isinstance(payload, dict) and isinstance(payload.get("data"), str):
            return base64.b64decode(payload["data"])
    except Exception:  # noqa: BLE001
        return None
    return None


def search_surface(surface, point, tolerance):
    """Required native closest-point search on `surface`.

    Returns ``(u, v, (x, y, z), distance, on_edge, ambiguous)``.
    Raises ``NativeSurfaceNearestError`` when the native library is missing,
    stale, or violates the ABI; raises ``SurfaceNearestInputError`` on invalid
    inputs. Never replays a Python solver.
    """
    nurbs_fn, cb_fn = _required_bindings()
    p = _point(point)
    tol = float(tolerance)
    closed_u = int(_is_closed(surface, 0))
    closed_v = int(_is_closed(surface, 1))
    c_target = (ctypes.c_double * 3)(*p)
    out = (ctypes.c_double * 6)()
    flags = (ctypes.c_ubyte * 2)()

    record = _encoded_record(surface)
    if record is not None:
        code = nurbs_fn(
            record,
            len(record),
            closed_u,
            closed_v,
            c_target,
            tol,
            out,
            flags,
        )
        if code != 1:  # 1 == NOT_RECOGNISED (e.g. BrepFace / PlaneSurface)
            return _decode_result(code, out, flags)

    du, dv = surface.Domain(0), surface.Domain(1)
    ku = array.array("d", _knots(surface, "KnotsU"))
    kv = array.array("d", _knots(surface, "KnotsV"))
    c_ku = (ctypes.c_double * len(ku)).from_buffer(ku) if ku else None
    c_kv = (ctypes.c_double * len(kv)).from_buffer(kv) if kv else None
    failures = []

    def evaluate(_ctx, u, v, out_xyz):
        try:
            q = surface.PointAt(u, v)
            x, y, z = _point(q)
            out_xyz[0], out_xyz[1], out_xyz[2] = x, y, z
            return 0
        except BaseException as exc:  # noqa: BLE001
            failures.append(exc)
            return -4

    callback = _SURFACE_CALLBACK(evaluate)
    code = cb_fn(
        float(du.T0),
        float(du.T1),
        float(dv.T0),
        float(dv.T1),
        c_ku,
        len(ku),
        c_kv,
        len(kv),
        closed_u,
        closed_v,
        callback,
        None,
        c_target,
        tol,
        out,
        flags,
    )
    if failures:
        raise failures[0]
    return _decode_result(code, out, flags)
