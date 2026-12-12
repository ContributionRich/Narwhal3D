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


_MESH_RECORD_MAX_VERTICES = 0x1000_0000
_MESH_RECORD_MAX_CORNERS = 0x2000_0000


class MeshRecordMetadata(C.Structure):
    _fields_ = [("recorded_polygons", C.c_size_t), ("offsets_len", C.c_size_t),
                ("indices_len", C.c_size_t), ("unique_valid_faces", C.c_size_t)]


_mesh_record_cache = None


def _mesh_record_binding():
    global _mesh_record_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _mesh_record_cache is not None and _mesh_record_cache[0] == key:
        return _mesh_record_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _mesh_record_cache is not None and _mesh_record_cache[0] == key:
            return _mesh_record_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_mesh_record_v1
            fn.argtypes = [C.c_uint32, C.c_uint32, C.c_uint64,
                           C.POINTER(C.c_uint32), C.c_size_t,
                           C.POINTER(C.c_uint32), C.c_size_t,
                           C.POINTER(C.c_uint32), C.c_size_t,
                           C.POINTER(C.c_uint32), C.c_size_t,
                           C.POINTER(MeshRecordMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _mesh_record_cache = key, fn
        return fn


def _pack_mesh_record(vertex_count, faces, bulk_triangles):
    if isinstance(vertex_count, bool):
        raise PreviewInputError("mesh record vertex_count must be an integer")
    try:
        vc = operator.index(vertex_count)
    except TypeError as exc:
        raise PreviewInputError("mesh record vertex_count must be an integer") from exc
    if not 0 <= vc <= _MESH_RECORD_MAX_VERTICES:
        raise PreviewInputError("mesh record vertex_count out of range")
    if bulk_triangles is not None:
        if faces is not None:
            raise PreviewInputError("mesh record accepts either faces or bulk_triangles")
        import numpy as np

        tri = np.ascontiguousarray(bulk_triangles)
        if tri.ndim != 2 or tri.shape[1] != 3:
            raise PreviewInputError("bulk triangles must have shape (M, 3)")
        if tri.dtype != np.uint32:
            if not np.issubdtype(tri.dtype, np.integer) or tri.dtype == np.bool_:
                raise PreviewInputError("bulk triangle indices must be unsigned 32-bit integers")
            if tri.size and (int(tri.min()) < 0 or int(tri.max()) > 0xFFFF_FFFF):
                raise PreviewInputError("bulk triangle index out of uint32 range")
            tri = np.ascontiguousarray(tri, dtype=np.uint32)
        face_count = int(tri.shape[0])
        raw_count = int(tri.size)
        raw_ptr = tri.ctypes.data_as(C.POINTER(C.c_uint32)) if raw_count else None
        return vc, 1, None, face_count, raw_ptr, raw_count, tri
    if faces is None:
        raise PreviewInputError("mesh record requires faces or bulk_triangles")
    sizes = array.array("I")
    raw = array.array("I")
    try:
        for face in faces:
            sizes.append(len(face))
            raw.extend(face)
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("mesh record polygon indices must be uint32 integers") from exc
    face_count = len(sizes)
    raw_count = len(raw)
    sizes_ptr = (C.c_uint32 * face_count).from_buffer(sizes) if face_count else None
    raw_ptr = (C.c_uint32 * raw_count).from_buffer(raw) if raw_count else None
    return vc, 0, sizes_ptr, face_count, raw_ptr, raw_count, (sizes, raw)


def mesh_record_polygons(vertex_count, faces=None, *, bulk_triangles=None):
    """Flatten display mesh polygons via native pure_core; returns `(offsets, indices)`."""
    global _native_calls
    import numpy as np

    fn = _mesh_record_binding()
    vc, mode, sizes_ptr, face_count, raw_ptr, raw_count, _keep = _pack_mesh_record(
        vertex_count, faces, bulk_triangles)
    meta = MeshRecordMetadata()
    code = fn(mode, 0, vc, sizes_ptr, face_count, raw_ptr, raw_count,
              None, 0, None, 0, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native mesh record refused invalid vertex index, overflow or inconsistent length")
    if code != -3:
        raise NativePreviewError(f"native mesh record size-query protocol status {code}")
    if (meta.recorded_polygons != face_count or
            meta.offsets_len != face_count + 1 or
            meta.indices_len != raw_count or
            meta.offsets_len > _MESH_RECORD_MAX_CORNERS + 1 or
            meta.indices_len > _MESH_RECORD_MAX_CORNERS or
            meta.unique_valid_faces > meta.recorded_polygons):
        raise NativePreviewError("native mesh record returned invalid output metadata")
    offsets = np.empty(meta.offsets_len, dtype=np.uint32)
    indices = np.empty(meta.indices_len, dtype=np.uint32)
    out_off_ptr = offsets.ctypes.data_as(C.POINTER(C.c_uint32))
    out_idx_ptr = indices.ctypes.data_as(C.POINTER(C.c_uint32)) if meta.indices_len else None
    meta2 = MeshRecordMetadata()
    code = fn(mode, 0, vc, sizes_ptr, face_count, raw_ptr, raw_count,
              out_off_ptr, meta.offsets_len, out_idx_ptr, meta.indices_len, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native mesh record refused invalid vertex index, overflow or inconsistent length")
    if code != 0:
        raise NativePreviewError(f"native mesh record write protocol status {code}")
    if (meta2.recorded_polygons != meta.recorded_polygons or
            meta2.offsets_len != meta.offsets_len or
            meta2.indices_len != meta.indices_len or
            meta2.unique_valid_faces != meta.unique_valid_faces):
        raise NativePreviewError("native mesh record returned inconsistent pass-2 metadata")
    _native_calls += 1
    return offsets, indices


def mesh_record_face_count(vertex_count, faces=None, *, bulk_triangles=None):
    """Count unique valid display mesh faces via native pure_core."""
    global _native_calls
    fn = _mesh_record_binding()
    vc, mode, sizes_ptr, face_count, raw_ptr, raw_count, _keep = _pack_mesh_record(
        vertex_count, faces, bulk_triangles)
    meta = MeshRecordMetadata()
    code = fn(mode, 1, vc, sizes_ptr, face_count, raw_ptr, raw_count,
              None, 0, None, 0, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native mesh record refused invalid vertex index, overflow or inconsistent length")
    if code != 0:
        raise NativePreviewError(f"native mesh record count protocol status {code}")
    if (meta.recorded_polygons != face_count or
            meta.offsets_len != face_count + 1 or
            meta.indices_len != raw_count or
            meta.unique_valid_faces > meta.recorded_polygons):
        raise NativePreviewError("native mesh record returned invalid count metadata")
    _native_calls += 1
    return int(meta.unique_valid_faces)
