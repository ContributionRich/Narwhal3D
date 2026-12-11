"""Rust-backed bounding-box arithmetic for the ``BoundingBox`` command.

Python owns only input unpacking, explicit frame extraction, and ctypes
marshalling to ``narwhal_pure_core``. No Python fallback arithmetic remains.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_DP = ctypes.POINTER(ctypes.c_double)
_SENTINEL_BITS = 0x7FF8000000000017
_SENTINEL = ctypes.c_double.from_buffer_copy(_SENTINEL_BITS.to_bytes(8, sys.byteorder)).value
_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeBoundingBoxError(RuntimeError):
    """Required native bounding-box support is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _binding():
    global _cache
    explicit = os.environ.get(_ENV_PATH)
    key = explicit or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    path = (Path(explicit).expanduser() if explicit
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeBoundingBoxError(f"BoundingBox native ABI mismatch: {path}")
            specs = {
                "corners": ([_DP, _DP, _DP, ctypes.c_size_t], "bounding_box_corners_v1"),
                "frame_bounds": ([_DP, _DP, _DP, ctypes.c_uint32, _DP, ctypes.c_size_t],
                                 "bounding_box_frame_bounds_v1"),
                "union": ([_DP, ctypes.c_size_t, _DP, ctypes.c_size_t],
                          "bounding_box_union_v1"),
                "box_points": ([_DP, _DP, ctypes.c_uint32, _DP, ctypes.c_size_t],
                               "bounding_box_points_v1"),
                "face_rectangles": (
                    [_DP, _DP, ctypes.c_uint32, ctypes.c_double,
                     ctypes.POINTER(ctypes.c_size_t), _DP, ctypes.c_size_t],
                    "bounding_box_face_rectangles_v1",
                ),
                "distribute": (
                    [_DP, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t),
                     ctypes.POINTER(ctypes.c_int32), ctypes.c_size_t,
                     _DP, ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                     _DP, ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)],
                    "distribute_v1",
                ),
            }
            fns = {}
            for name, (argtypes, symbol) in specs.items():
                fn = getattr(lib, "narwhal_pure_core_" + symbol)
                fn.argtypes, fn.restype = argtypes, ctypes.c_int32
                fns[name] = fn
            fns["library"] = lib
        except (AttributeError, OSError) as exc:
            raise NativeBoundingBoxError(
                f"required BoundingBox native library missing or stale: {path}: {exc}") from exc
        _cache = (key, fns)
        return fns


def _vec3(point):
    try:
        values = tuple(point)
    except TypeError:
        values = (point[0], point[1], point[2])
    if len(values) != 3:
        raise ValueError("expected a 3-coordinate point")
    try:
        return (float(values[0]), float(values[1]), float(values[2]))
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"expected real coordinates: {exc}") from exc


def _frame_values(frame):
    origin = _vec3(frame.origin)
    xaxis = _vec3(frame.xaxis)
    yaxis = _vec3(frame.yaxis)
    z = getattr(frame, "zaxis", None)
    if z is None:
        return origin + xaxis + yaxis, 0
    return origin + xaxis + yaxis + _vec3(z), 1


def _view(buf):
    return (ctypes.c_double * len(buf)).from_buffer(buf)


def _call(fn, args, out_len):
    global _native_calls
    out = array.array("d", [_SENTINEL]) * out_len
    try:
        code = fn(*args, _view(out), out_len)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeBoundingBoxError(f"BoundingBox native ABI call failed: {exc}") from exc
    if code != 0:
        if any(ctypes.c_uint64.from_buffer_copy(
                ctypes.c_double(v)).value != _SENTINEL_BITS for v in out):
            raise NativeBoundingBoxError("BoundingBox native error wrote output buffer")
        if code == -4:
            raise ValueError("at least one bound is required")
        if code == -2:
            raise ValueError("invalid bounding-box coordinates or frame")
        raise NativeBoundingBoxError(f"BoundingBox native protocol failure ({code})")
    if not all(math.isfinite(v) for v in out):
        raise NativeBoundingBoxError("BoundingBox native returned non-finite output")
    _native_calls += 1
    return out


def corners(minimum, maximum):
    """Return all eight corners of an axis-aligned box."""
    fn = _binding()["corners"]
    lo = array.array("d", _vec3(minimum))
    hi = array.array("d", _vec3(maximum))
    out = _call(fn, (_view(lo), _view(hi)), 24)
    return tuple((out[i], out[i + 1], out[i + 2]) for i in range(0, 24, 3))


def frame_bounds(minimum, maximum, frame):
    """Return ``(min_u, min_v, min_w), (max_u, max_v, max_w)`` in ``frame``."""
    fn = _binding()["frame_bounds"]
    lo = array.array("d", _vec3(minimum))
    hi = array.array("d", _vec3(maximum))
    frame_vals, has_z = _frame_values(frame)
    frame_buf = array.array("d", frame_vals)
    out = _call(fn, (_view(lo), _view(hi), _view(frame_buf), has_z), 6)
    return ((out[0], out[1], out[2]), (out[3], out[4], out[5]))


def union_bounds(bounds):
    """Union an iterable of ``(minimum, maximum)`` triples."""
    fn = _binding()["union"]
    flat = array.array("d")
    count = 0
    for item in bounds:
        lo, hi = item
        flat.extend(_vec3(lo))
        flat.extend(_vec3(hi))
        count += 1
    in_ptr = _view(flat) if count else None
    out = _call(fn, (in_ptr, count), 6)
    return ((out[0], out[1], out[2]), (out[3], out[4], out[5]))


def box_points(bounds, frame):
    """Return the two world points and normal height for an exact box producer."""
    fn = _binding()["box_points"]
    minimum, maximum = bounds
    bounds_buf = array.array("d", _vec3(minimum) + _vec3(maximum))
    frame_vals, has_z = _frame_values(frame)
    frame_buf = array.array("d", frame_vals)
    out = _call(fn, (_view(bounds_buf), _view(frame_buf), has_z), 7)
    return ((out[0], out[1], out[2]), (out[3], out[4], out[5]), out[6])


def face_rectangles(bounds, frame, tol=1e-12):
    """Return closed 5-point world-space face rectangles for a bounding box."""
    global _native_calls
    fn = _binding()["face_rectangles"]
    minimum, maximum = bounds
    bounds_buf = array.array("d", _vec3(minimum) + _vec3(maximum))
    frame_vals, has_z = _frame_values(frame)
    frame_buf = array.array("d", frame_vals)
    count = ctypes.c_size_t(0xDEADBEEF)
    out = array.array("d", [_SENTINEL]) * 90
    try:
        code = fn(_view(bounds_buf), _view(frame_buf), has_z, float(tol),
                  ctypes.byref(count), _view(out), 90)
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeBoundingBoxError(f"BoundingBox native ABI call failed: {exc}") from exc
    if code != 0:
        if count.value != 0xDEADBEEF or any(
                ctypes.c_uint64.from_buffer_copy(ctypes.c_double(v)).value != _SENTINEL_BITS
                for v in out):
            raise NativeBoundingBoxError("BoundingBox native error wrote output buffer")
        if code == -2:
            raise ValueError("invalid bounding-box coordinates or frame")
        raise NativeBoundingBoxError(f"BoundingBox native protocol failure ({code})")
    n = int(count.value)
    if n > 6:
        raise NativeBoundingBoxError(f"BoundingBox native returned invalid rectangle count ({n})")
    used = n * 15
    if not all(math.isfinite(out[i]) for i in range(used)):
        raise NativeBoundingBoxError("BoundingBox native returned non-finite output")
    _native_calls += 1
    return tuple(
        tuple((out[base + j], out[base + j + 1], out[base + j + 2]) for j in range(0, 15, 3))
        for base in range(0, used, 15)
    )


_DISTRIBUTE_AXIS = {"XAxis": 0, "YAxis": 1, "ZAxis": 2, 0: 0, 1: 1, 2: 2}
_DISTRIBUTE_MODE = {"Gap": 0, "Center": 1, 0: 0, 1: 1}


class TooFewDistributeUnitsError(ValueError):
    """Fewer than three objects (groups counted once) were supplied to Distribute."""


def distribute_offsets(world_bounds, group_lists, frame, axis, mode="Gap"):
    """Compute per-object world translation vectors for ``Distribute`` in Rust.

    ``world_bounds`` is a sequence of ``(min_pt, max_pt)`` triples in document order;
    ``group_lists`` is a parallel sequence of integer group-index iterables.
    Returns ``(offsets, unit_count)`` where ``offsets`` is a tuple of ``(dx, dy, dz)``
    world translations in input order.
    """
    global _native_calls
    if axis not in _DISTRIBUTE_AXIS:
        raise ValueError(f"unsupported Distribute axis: {axis!r}")
    if mode not in _DISTRIBUTE_MODE:
        raise ValueError(f"unsupported Distribute mode: {mode!r}")
    bounds_seq = list(world_bounds)
    groups_seq = list(group_lists)
    if len(bounds_seq) != len(groups_seq):
        raise ValueError("world_bounds and group_lists must have the same length")
    n = len(bounds_seq)
    if n == 0:
        raise TooFewDistributeUnitsError(
            "Distribute requires at least 3 objects (groups count as one)"
        )
    fn = _binding()["distribute"]
    flat_bounds = array.array("d")
    for lo, hi in bounds_seq:
        flat_bounds.extend(_vec3(lo))
        flat_bounds.extend(_vec3(hi))
    offsets_list = [0]
    gids_list = []
    for glist in groups_seq:
        for gid in glist:
            gids_list.append(int(gid))
        offsets_list.append(len(gids_list))
    c_offsets = (ctypes.c_size_t * len(offsets_list))(*offsets_list)
    c_gids = (ctypes.c_int32 * len(gids_list))(*gids_list) if gids_list else None
    frame_vals, has_z = _frame_values(frame)
    frame_buf = array.array("d", frame_vals)
    out_len = n * 3
    out = array.array("d", [_SENTINEL]) * out_len
    unit_count = ctypes.c_size_t(0xDEADBEEF)
    try:
        code = fn(
            _view(flat_bounds), n, c_offsets, c_gids, len(gids_list),
            _view(frame_buf), has_z, _DISTRIBUTE_AXIS[axis], _DISTRIBUTE_MODE[mode],
            _view(out), out_len, ctypes.byref(unit_count),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeBoundingBoxError(f"Distribute native ABI call failed: {exc}") from exc
    if code != 0:
        if unit_count.value != 0xDEADBEEF or any(
                ctypes.c_uint64.from_buffer_copy(ctypes.c_double(v)).value != _SENTINEL_BITS
                for v in out):
            raise NativeBoundingBoxError("Distribute native error wrote output buffer")
        if code == -5:
            raise TooFewDistributeUnitsError(
                "Distribute requires at least 3 objects (groups count as one)"
            )
        if code == -2:
            raise ValueError("invalid bounding-box coordinates, groups, or CPlane frame")
        raise NativeBoundingBoxError(f"Distribute native protocol failure ({code})")
    if not all(math.isfinite(v) for v in out):
        raise NativeBoundingBoxError("Distribute native returned non-finite output")
    _native_calls += 1
    deltas = tuple((out[i], out[i + 1], out[i + 2]) for i in range(0, out_len, 3))
    return deltas, int(unit_count.value)


def report(label, bounds):
    """Format the measured extreme corners and dimensions for one output box."""
    minimum, maximum = bounds
    size = tuple(maximum[i] - minimum[i] for i in range(3))
    fmt = lambda point: "(" + ", ".join(f"{value:.6g}" for value in point) + ")"
    return (f"{label}: min {fmt(minimum)} max {fmt(maximum)} "
            f"size ({size[0]:.6g} x {size[1]:.6g} x {size[2]:.6g})")


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
