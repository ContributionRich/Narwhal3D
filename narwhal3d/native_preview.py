"""Required display sampler ABI. Python owns ctypes and arbitrary plane callbacks only.

Safety correction: malformed/nonfinite inputs, segment counts outside 1..100000,
and nonfinite computed coordinates are explicitly refused. No Python math replay.
"""
import array
import ctypes as C
import operator
import os
from pathlib import Path
import sys
import threading


class NativePreviewError(RuntimeError):
    """Missing/stale native library or invalid native protocol."""


class PreviewInputError(ValueError):
    """Unsafe, malformed or resource-excessive preview request."""


class Metadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t),
                ("lengths", C.c_size_t * 3)]


class ExtrudeSrfMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_EXTRUDESRF_MAX_ROWS = 300_000
_EXTRUDESRF_MAX_VALUES = 6_600_000

_cache = None
_extrudesrf_cache = None
_lock = threading.Lock()
_native_calls = 0


def _binding():
    global _cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_sample_v1
            fn.argtypes = [C.c_uint32, C.POINTER(C.c_double), C.c_size_t,
                           C.c_size_t, C.c_uint32, C.POINTER(C.c_double),
                           C.c_size_t, C.POINTER(Metadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _cache = key, fn
        return fn


def _point(p):
    try:
        values = tuple(p)
        if len(values) != 3:
            raise PreviewInputError("preview point must contain exactly three coordinates")
        return tuple(map(float, values))
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("preview point must contain three real coordinates") from exc


def _scalar(value):
    try:
        return float(value)
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("preview scalar must be a real number") from exc


def _sample(op, data, segments, flags=0):
    global _native_calls
    fn = _binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if op != 6 and not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    values = array.array("d", data)
    # Buffer sizing is host marshalling, not sampling. Bound before allocating.
    capacity = (15 if op == 6 else (n + 1) * 9 if op == 5 else
                (n + 1) * 3 + 6 if op == 4 else (n + 1) * 3)
    output = array.array("d", bytes(capacity * 8))
    meta = Metadata()
    code = fn(op, (C.c_double * len(values)).from_buffer(values), len(values),
              n, flags, (C.c_double * capacity).from_buffer(output), capacity,
              C.byref(meta))
    if code == -2:
        raise PreviewInputError("native preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native preview protocol status {code}")
    if (meta.rows > 3 or meta.values > capacity or
            sum(meta.lengths[:meta.rows]) * 3 != meta.values or
            any(meta.lengths[meta.rows:])):
        raise NativePreviewError("native preview returned invalid output metadata")
    rows, offset = [], 0
    for count in meta.lengths[:meta.rows]:
        stop = offset + count * 3
        rows.append(list(zip(output[offset:stop:3], output[offset+1:stop:3], output[offset+2:stop:3])))
        offset = stop
    _native_calls += 1
    return rows


def circle(plane, center, radius, segments):
    return _sample(1, _point(center) + _point(plane.xaxis) + _point(plane.yaxis) + (_scalar(radius),), segments)[0]


def ring(center, u, v, radius, segments):
    return _sample(2, _point(center) + _point(u) + _point(v) + (_scalar(radius),), segments)[0]


def polygon(plane, center, radius, sides, inscribed=True, *, start_angle=0.0, direction=1.0):
    # Old public helper returns [] for fewer than three sides, including negative.
    if sides < 3:
        return []
    return _sample(3, _point(center) + _point(plane.xaxis) + _point(plane.yaxis) +
                   (_scalar(radius), _scalar(start_angle), _scalar(direction)), sides, int(bool(inscribed)))[0]


def rectangle(plane, corner, opposite):
    # The native op draws at the elevation (w) of its SECOND point; the rectangle
    # lies at the FIRST corner's elevation, exactly as `bridge.make_rectangle`
    # commits it (report #151), so the opposite corner is passed at that w.
    first = _point(plane.from_world(corner))
    other = _point(plane.from_world(opposite))
    local = _sample(6, first + other[:2] + first[2:], 0)[0]
    return [plane.to_world(*p) for p in local]


def picked_ellipse(points, cursor, segments):
    center = _point(points[0])
    axis = _point(points[1]) if len(points) > 1 else center
    axis2 = _point(points[2]) if len(points) > 2 else _point(cursor)
    rows = _sample(4, center + axis + axis2 + _point(cursor), segments, min(3, len(points)))
    # Construction lines preserve the host pick objects/types, not just coordinates.
    if len(points) == 1:
        return [[points[0], cursor]]
    if len(points) == 2:
        if len(rows[0]) == 2:
            return [[points[0], points[1]], [points[0], cursor]]
        return [rows[0], [points[0], tuple(cursor)]]
    return rows


def ellipsoid(args, cursor, plane, segments):
    center = _point(args[0])
    axis = _point(args[1]) if len(args) > 1 else center
    size = _scalar(args[2]) if len(args) > 2 else 0.0
    normal = _point(plane.zaxis) if len(args) > 1 else (0.0, 0.0, 0.0)
    rows = _sample(5, center + axis + _point(cursor) + normal +
                   (size,), segments, min(3, len(args)))
    if len(args) == 1:
        return [[args[0], tuple(cursor)]]
    if len(rows) == 1 and len(rows[0]) == 2:
        return [[args[0], args[1]]]
    return rows


def _extrudesrf_binding():
    global _extrudesrf_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _extrudesrf_cache is not None and _extrudesrf_cache[0] == key:
        return _extrudesrf_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _extrudesrf_cache is not None and _extrudesrf_cache[0] == key:
            return _extrudesrf_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_extrudesrf_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.c_uint32,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(ExtrudeSrfMetadata),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required ExtrudeSrf preview library missing or stale: {path}: {exc}") from exc
        _extrudesrf_cache = key, fn
        return fn


def extrudesrf(edges, corners, direction, origin, cursor, *, both_sides=False):
    """Display-only ExtrudeSrf edge-and-corner preview packet via pure_core."""
    global _native_calls
    fn = _extrudesrf_binding()
    edge_data = []
    edge_offsets = []
    if edges:
        edge_offsets.append(0)
        total_pts = 0
        for edge in edges:
            pts = [_point(p) for p in edge]
            if len(pts) < 2:
                raise PreviewInputError("ExtrudeSrf preview edge must contain at least two points")
            total_pts += len(pts)
            edge_offsets.append(total_pts)
            for p in pts:
                edge_data.extend(p)
    corner_data = []
    for c in corners:
        corner_data.extend(_point(c))
    params_arr = array.array("d", _point(direction) + _point(origin) + _point(cursor))
    edge_arr = array.array("d", edge_data)
    corner_arr = array.array("d", corner_data)
    edge_ptr = (C.c_double * len(edge_arr)).from_buffer(edge_arr) if edge_arr else None
    offset_arr = (C.c_size_t * len(edge_offsets))(*edge_offsets) if edge_offsets else None
    corner_ptr = (C.c_double * len(corner_arr)).from_buffer(corner_arr) if corner_arr else None
    params_ptr = (C.c_double * 9).from_buffer(params_arr)
    flags = 1 if both_sides else 0

    meta = ExtrudeSrfMetadata()
    code = fn(
        edge_ptr, len(edge_arr),
        offset_arr, len(edge_offsets),
        corner_ptr, len(corner_arr),
        params_ptr, 9,
        flags,
        None, 0,
        None, 0,
        C.byref(meta),
    )
    if code == -2:
        raise PreviewInputError("native ExtrudeSrf preview refused nonfinite, malformed or excessive input/output")
    if code == 0:
        if meta.rows != 0 or meta.values != 0:
            raise NativePreviewError("native ExtrudeSrf preview returned inconsistent empty metadata")
        _native_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native ExtrudeSrf preview protocol status {code}")
    if (meta.rows == 0 or meta.rows > _EXTRUDESRF_MAX_ROWS or
            meta.values == 0 or meta.values > _EXTRUDESRF_MAX_VALUES or
            meta.values % 3 != 0):
        raise NativePreviewError("native ExtrudeSrf preview returned out-of-bounds or invalid metadata")

    out_coords = array.array("d", bytes(meta.values * 8))
    out_offsets = (C.c_size_t * (meta.rows + 1))()
    meta2 = ExtrudeSrfMetadata()
    code2 = fn(
        edge_ptr, len(edge_arr),
        offset_arr, len(edge_offsets),
        corner_ptr, len(corner_arr),
        params_ptr, 9,
        flags,
        (C.c_double * meta.values).from_buffer(out_coords), meta.values,
        out_offsets, meta.rows + 1,
        C.byref(meta2),
    )
    if code2 == -2:
        raise PreviewInputError("native ExtrudeSrf preview refused nonfinite, malformed or excessive input/output")
    if code2 != 0:
        raise NativePreviewError(f"native ExtrudeSrf preview pass-2 protocol status {code2}")
    if meta2.rows != meta.rows or meta2.values != meta.values:
        raise NativePreviewError("native ExtrudeSrf preview pass-2 metadata mismatch")
    total_pts = meta2.values // 3
    if out_offsets[0] != 0 or out_offsets[meta2.rows] != total_pts:
        raise NativePreviewError("native ExtrudeSrf preview returned invalid row offsets")

    rows = []
    prev = 0
    for i in range(meta2.rows):
        stop = out_offsets[i + 1]
        if stop < prev or stop > total_pts:
            raise NativePreviewError("native ExtrudeSrf preview returned non-monotonic row offsets")
        c0, c1 = prev * 3, stop * 3
        rows.append(list(zip(out_coords[c0:c1:3], out_coords[c0 + 1:c1:3], out_coords[c0 + 2:c1:3])))
        prev = stop
    _native_calls += 1
    return rows
