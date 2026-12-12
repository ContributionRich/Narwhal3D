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


_cache = None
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


_MAX_RIGID_DISPLAY_VERTICES = 4_000_000
_rigid_cache = None


class RigidDisplayMeta(C.Structure):
    _fields_ = [("admitted", C.c_uint32), ("vertex_count", C.c_size_t),
                ("coord_values", C.c_size_t)]


def _rigid_display_binding():
    global _rigid_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _rigid_cache is not None and _rigid_cache[0] == key:
        return _rigid_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _rigid_cache is not None and _rigid_cache[0] == key:
            return _rigid_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_rigid_display_reuse_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(RigidDisplayMeta),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _rigid_cache = key, fn
        return fn


def _matrix16(matrix):
    try:
        items = tuple(matrix)
    except TypeError as exc:
        raise PreviewInputError("rigid matrix must contain 16 real entries") from exc
    if len(items) == 4:
        try:
            rows = [tuple(row) for row in items]
        except TypeError:
            rows = None
        if rows is not None and all(len(r) == 4 for r in rows):
            items = tuple(v for r in rows for v in r)
    if len(items) != 16:
        raise PreviewInputError("rigid matrix must contain 16 real entries")
    return array.array("d", (_scalar(v) for v in items))


def _flat_xyz(verts):
    try:
        mv = memoryview(verts)
    except TypeError:
        mv = None
    if mv is not None and mv.format == "d" and mv.c_contiguous:
        if mv.ndim == 2:
            if mv.shape[1] != 3:
                raise PreviewInputError("display vertices must have shape (N, 3)")
            if mv.shape[0] == 0:
                return array.array("d"), 0
            flat = mv.cast("B").cast("d")
        elif mv.ndim == 1:
            if len(mv) % 3 != 0:
                raise PreviewInputError("flat display vertices length must be a multiple of 3")
            flat = mv
        else:
            raise PreviewInputError("display vertices must be 1D or 2D")
        if len(flat) > _MAX_RIGID_DISPLAY_VERTICES * 3:
            raise PreviewInputError("display vertex count exceeds native bound")
        if mv.readonly:
            buf = array.array("d", flat)
            return buf, len(buf)
        return flat, len(flat)
    buf = array.array("d")
    for p in verts:
        x, y, z = _point(p)
        buf.append(x)
        buf.append(y)
        buf.append(z)
        if len(buf) > _MAX_RIGID_DISPLAY_VERTICES * 3:
            raise PreviewInputError("display vertex count exceeds native bound")
    return buf, len(buf)


def admit_rigid_display_transform(matrix, prev=None):
    """Admit row-major 4x4 proper-rigid ``matrix`` and optionally compose ``matrix @ prev``.

    Returns a 16-float tuple on proper-rigid admission, or ``None`` on ordinary cache miss
    (reflection, scale, shear, projective). Raises on missing library or invalid/nonfinite input.
    """
    global _native_calls
    fn = _rigid_display_binding()
    step = _matrix16(matrix)
    step_ptr = (C.c_double * 16).from_buffer(step)
    if prev is not None:
        prev_arr = _matrix16(prev)
        prev_ptr, prev_len = (C.c_double * 16).from_buffer(prev_arr), 16
    else:
        prev_ptr, prev_len = None, 0
    out_mat = array.array("d", bytes(16 * 8))
    meta = RigidDisplayMeta()
    code = fn(
        step_ptr, 16, prev_ptr, prev_len, None, 0,
        (C.c_double * 16).from_buffer(out_mat), 16, None, 0, C.byref(meta),
    )
    if code == 1:
        if meta.admitted != 0 or meta.vertex_count != 0 or meta.coord_values != 0:
            raise NativePreviewError("native rigid display returned invalid miss metadata")
        _native_calls += 1
        return None
    if code == -2:
        raise PreviewInputError("native rigid display refused nonfinite or malformed matrix")
    if code != 0:
        raise NativePreviewError(f"native rigid display protocol status {code}")
    if meta.admitted != 1 or meta.vertex_count != 0 or meta.coord_values != 0:
        raise NativePreviewError("native rigid display returned invalid output metadata")
    _native_calls += 1
    return tuple(out_mat)


def apply_rigid_display_vertices(verts, mat16):
    """Apply a proper-rigid row-major 4x4 matrix to display vertices via 2-pass native FFI."""
    global _native_calls
    fn = _rigid_display_binding()
    step = _matrix16(mat16)
    step_ptr = (C.c_double * 16).from_buffer(step)
    in_buf, in_len = _flat_xyz(verts)
    in_ptr = (C.c_double * in_len).from_buffer(in_buf) if in_len else None
    meta = RigidDisplayMeta()
    code = fn(step_ptr, 16, None, 0, in_ptr, in_len, None, 0, None, 0, C.byref(meta))
    if code == 1:
        raise PreviewInputError("native rigid display refused non-rigid matrix")
    if code == -2:
        raise PreviewInputError("native rigid display refused nonfinite, malformed or excessive input")
    if code != -3:
        raise NativePreviewError(f"native rigid display query protocol status {code}")
    if (meta.admitted != 1 or meta.vertex_count > _MAX_RIGID_DISPLAY_VERTICES or
            meta.coord_values != meta.vertex_count * 3 or meta.coord_values != in_len):
        raise NativePreviewError("native rigid display returned invalid query metadata")
    out_mat = array.array("d", bytes(16 * 8))
    out_xyz = array.array("d", bytes(meta.coord_values * 8))
    out_xyz_ptr = (C.c_double * meta.coord_values).from_buffer(out_xyz) if meta.coord_values else None
    meta2 = RigidDisplayMeta()
    code = fn(
        step_ptr, 16, None, 0, in_ptr, in_len,
        (C.c_double * 16).from_buffer(out_mat), 16,
        out_xyz_ptr, meta.coord_values, C.byref(meta2),
    )
    if code == -2:
        raise PreviewInputError("native rigid display refused nonfinite output or malformed input")
    if code != 0:
        raise NativePreviewError(f"native rigid display protocol status {code}")
    if (meta2.admitted != 1 or meta2.vertex_count != meta.vertex_count or
            meta2.coord_values != meta.coord_values):
        raise NativePreviewError("native rigid display returned invalid output metadata")
    _native_calls += 1
    return out_xyz
