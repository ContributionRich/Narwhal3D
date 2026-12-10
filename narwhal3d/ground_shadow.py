"""Soft ground-shadow geometry for Rendered display mode; no `bpy` dependency.

All geometric computation lives in Rust (`native/pure_core/src/ground_shadow.rs`).
"""
from __future__ import annotations

import array
import ctypes as ct
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
_DP, _U8P, _SZP = ct.POINTER(ct.c_double), ct.POINTER(ct.c_uint8), ct.POINTER(ct.c_size_t)
_LOCK = threading.Lock()
_CACHE = None
_NATIVE_CALLS = 0


class NativeGroundShadowError(RuntimeError):
    """Required native ground-shadow support is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so"


def _reset_for_tests():
    global _CACHE
    with _LOCK:
        _CACHE = None


def _binding():
    global _CACHE
    explicit = os.environ.get(_ENV)
    key = ("env", explicit) if explicit is not None else ("pkg", None)
    if _CACHE is not None and _CACHE[0] == key:
        return _CACHE[1]
    with _LOCK:
        if _CACHE is not None and _CACHE[0] == key:
            return _CACHE[1]
        if key[0] == "env":
            if not explicit:
                raise NativeGroundShadowError(f"{_ENV} is empty")
            path = Path(explicit).expanduser()
        else:
            path = Path(__file__).resolve().parent / "native" / _library_name()
        try:
            lib = ct.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], ct.c_uint32
            if ver() != 1:
                raise NativeGroundShadowError(f"ground-shadow ABI mismatch: {path}")
            sz, db, u8 = ct.c_size_t, ct.c_double, ct.c_uint8
            specs = {
                "convex_hull": ([_DP, sz, _DP, sz, _SZP], "convex_hull_v1"),
                "ground_altitude": ([_DP, sz, _DP, _U8P], "ground_altitude_v1"),
                "visible_from": ([db, u8, db, u8, db, _U8P], "visible_from_v1"),
                "scene": ([_DP, _SZP, _DP, _DP, sz, _DP, _DP, sz, _SZP], "scene_v1"),
            }
            fns = {"_lib": lib}
            for name, (args, sym) in specs.items():
                fn = getattr(lib, "narwhal_pure_core_ground_shadow_" + sym)
                fn.argtypes, fn.restype = args, ct.c_int32
                fns[name] = fn
        except (AttributeError, OSError) as exc:
            raise NativeGroundShadowError(
                f"ground-shadow native library missing/stale: {path}: {exc}") from exc
        _CACHE = (key, fns)
        return fns


def _call(fn, *args):
    global _NATIVE_CALLS
    try:
        rc = fn(*args)
    except (ct.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeGroundShadowError(f"ground-shadow ABI call failed: {exc}") from exc
    _NATIVE_CALLS += 1
    return rc


def _dbuf(vals):
    b = array.array("d", vals)
    return b, ((ct.c_double * len(b)).from_buffer(b) if b else None)


def convex_hull(points):
    """CCW 2-D convex hull of `points`, no repeated end point."""
    fn = _binding()["convex_hull"]
    flat = array.array("d")
    for p in points:
        flat.append(float(p[0]))
        flat.append(float(p[1]))
    n = len(flat) // 2
    ptr = (ct.c_double * len(flat)).from_buffer(flat) if flat else None
    obuf, optr = _dbuf([0.0] * (n * 2))
    olen = ct.c_size_t(0)
    rc = _call(fn, ptr, n, optr, n, ct.byref(olen))
    if rc == -2:
        raise ValueError("non-finite convex_hull coordinates")
    if rc != 0:
        raise NativeGroundShadowError(f"convex_hull failed ({rc})")
    return [(obuf[2 * i], obuf[2 * i + 1]) for i in range(olen.value)]


def ground_altitude(objects):
    """Lowest z of `(hull, zmin, zmax)` objects, or None."""
    fn = _binding()["ground_altitude"]
    buf, ptr = _dbuf(float(o[1]) for o in (objects or ()))
    oz, ohas = ct.c_double(0.0), ct.c_uint8(0)
    rc = _call(fn, ptr, len(buf), ct.byref(oz), ct.byref(ohas))
    if rc == -2:
        raise ValueError("non-finite ground altitude")
    if rc != 0:
        raise NativeGroundShadowError(f"ground_altitude failed ({rc})")
    return float(oz.value) if ohas.value else None


def visible_from(ground_z, eye=None, view_dir_z=None):
    """Whether the top of `z = ground_z` faces the camera."""
    fn = _binding()["visible_from"]
    ov = ct.c_uint8(0)
    rc = _call(fn, float(ground_z), int(eye is not None), float(eye[2]) if eye is not None else 0.0,
               int(view_dir_z is not None), float(view_dir_z) if view_dir_z is not None else 0.0,
               ct.byref(ov))
    if rc == -2:
        raise ValueError("non-finite visibility input")
    if rc != 0:
        raise NativeGroundShadowError(f"visible_from failed ({rc})")
    return bool(ov.value)


def scene_shadow(objects):
    """Every object's shadow on the shared ground plane: `(positions, alphas)`."""
    fn = _binding()["scene"]
    items = list(objects or ())
    coords, counts, zmins, zmaxs = array.array("d"), [], array.array("d"), array.array("d")
    for hull, zmin, zmax in items:
        c0 = len(coords)
        for p in hull:
            coords.append(float(p[0]))
            coords.append(float(p[1]))
        counts.append((len(coords) - c0) // 2)
        zmins.append(float(zmin))
        zmaxs.append(float(zmax))
    n = len(items)
    cptr = (ct.c_double * len(coords)).from_buffer(coords) if coords else None
    kptr = (ct.c_size_t * n)(*counts) if n else None
    z0p = (ct.c_double * n).from_buffer(zmins) if n else None
    z1p = (ct.c_double * n).from_buffer(zmaxs) if n else None
    out_n = ct.c_size_t(0)
    rc = _call(fn, cptr, kptr, z0p, z1p, n, None, None, 0, ct.byref(out_n))
    if rc == 0:
        return [], []
    if rc != -3:
        raise NativeGroundShadowError(f"scene_shadow query failed ({rc})")
    m = out_n.value
    if m == 0:
        return [], []
    pbuf, pptr = _dbuf([0.0] * (m * 3))
    abuf, aptr = _dbuf([0.0] * m)
    rc = _call(fn, cptr, kptr, z0p, z1p, n, pptr, aptr, m, ct.byref(out_n))
    if rc != 0:
        raise NativeGroundShadowError(f"scene_shadow failed ({rc})")
    k = out_n.value
    return [(pbuf[3 * i], pbuf[3 * i + 1], pbuf[3 * i + 2]) for i in range(k)], list(abuf)
