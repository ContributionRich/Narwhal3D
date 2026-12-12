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


# Display-only preorder MeshPart tree packet (Issue #760).
# Python owns only ctypes marshaling and caller-buffer lifetime handles.
_MESH_MAX_PARTS = 0x10_0000
_MESH_MAX_VERTICES = 0x1000_0000
_MESH_MAX_CORNERS = 0x2000_0000
_MESH_PROGRAM_MAX = 16
_MESH_MAX_BYTES = 1 << 30
_MESH_PART_SIZE = 80 + 8 * C.sizeof(C.c_void_p)
_mesh_tree_cache = None


class MeshTreeNodeInput(C.Structure):
    _fields_ = [
        ("flags", C.c_uint32), ("child_offset", C.c_uint32),
        ("child_count", C.c_uint32), ("reserved", C.c_uint32),
        ("positions", C.c_void_p), ("positions_len", C.c_uint64),
        ("face_offsets", C.c_void_p), ("face_offsets_len", C.c_uint64),
        ("face_indices", C.c_void_p), ("face_indices_len", C.c_uint64),
        ("loose_edges", C.c_void_p), ("loose_edges_len", C.c_uint64),
        ("split_edges", C.c_void_p), ("split_edges_len", C.c_uint64),
        ("program", C.c_void_p), ("program_len", C.c_uint32),
        ("has_uv_frame", C.c_uint32), ("uv_frame", C.c_void_p),
        ("weld_distance", C.c_double), ("sharp_angle", C.c_double),
        ("dissolve_angle", C.c_double),
    ]


class MeshTreeEdgeInput(C.Structure):
    _fields_ = [
        ("child_node", C.c_uint32), ("has_matrix", C.c_uint32),
        ("matrix", C.c_float * 16),
    ]


class MeshTreeOutputBuffers(C.Structure):
    _fields_ = [
        ("parts", C.c_void_p), ("parts_cap", C.c_size_t),
        ("positions", C.c_void_p), ("positions_cap", C.c_size_t),
        ("face_offsets", C.c_void_p), ("face_offsets_cap", C.c_size_t),
        ("face_indices", C.c_void_p), ("face_indices_cap", C.c_size_t),
        ("loose_edges", C.c_void_p), ("loose_edges_cap", C.c_size_t),
        ("split_edges", C.c_void_p), ("split_edges_cap", C.c_size_t),
        ("uv_frames", C.c_void_p), ("uv_frames_cap", C.c_size_t),
        ("matrices", C.c_void_p), ("matrices_cap", C.c_size_t),
        ("programs", C.c_void_p), ("programs_cap", C.c_size_t),
    ]


class MeshTreePacketMeta(C.Structure):
    _fields_ = [
        ("part_count", C.c_size_t), ("positions_len", C.c_size_t),
        ("face_offsets_len", C.c_size_t), ("face_indices_len", C.c_size_t),
        ("loose_edges_len", C.c_size_t), ("split_edges_len", C.c_size_t),
        ("uv_frames_len", C.c_size_t), ("matrices_len", C.c_size_t),
        ("programs_len", C.c_size_t),
    ]


def _mesh_tree_binding():
    global _mesh_tree_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _mesh_tree_cache is not None and _mesh_tree_cache[0] == key:
        return _mesh_tree_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _mesh_tree_cache is not None and _mesh_tree_cache[0] == key:
            return _mesh_tree_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_mesh_tree_packet_v1
            fn.argtypes = [
                C.POINTER(MeshTreeNodeInput), C.c_size_t,
                C.POINTER(MeshTreeEdgeInput), C.c_size_t,
                C.c_size_t, C.POINTER(MeshTreeOutputBuffers),
                C.POINTER(MeshTreePacketMeta),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required mesh-tree library missing or stale: {path}: {exc}") from exc
        _mesh_tree_cache = key, fn
        return fn


def _flatten_values(data):
    out = []
    for item in data:
        if isinstance(item, (tuple, list)):
            out.extend(item)
        else:
            out.append(item)
    return out


def _flat_buf(data, fmt, ctype, valid_fmts, itemsize, keep):
    if data is None:
        return None, 0
    try:
        mv = memoryview(data)
    except TypeError:
        mv = None
    if mv is not None:
        if mv.nbytes == 0:
            return None, 0
        if mv.c_contiguous and mv.itemsize == itemsize and mv.format in valid_fmts:
            flat = mv.cast("B").cast(fmt)
            if not mv.readonly:
                buf = (ctype * len(flat)).from_buffer(flat)
                keep.append((data, flat, buf))
                return C.addressof(buf), len(flat)
            arr = array.array(fmt, flat)
            buf = (ctype * len(arr)).from_buffer(arr)
            keep.append((arr, buf))
            return C.addressof(buf), len(arr)
        raw = mv.tolist()
        vals = _flatten_values(raw) if mv.ndim > 1 else raw
    else:
        vals = _flatten_values(data)
    if not vals:
        return None, 0
    try:
        arr = array.array(fmt, vals)
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError(f"invalid mesh-tree buffer values: {exc}") from exc
    buf = (ctype * len(arr)).from_buffer(arr)
    keep.append((arr, buf))
    return C.addressof(buf), len(arr)


def _check_meta(meta):
    if not (1 <= meta.part_count <= _MESH_MAX_PARTS):
        raise NativePreviewError("native mesh-tree returned invalid part_count")
    if (meta.positions_len > _MESH_MAX_VERTICES * 3 or meta.positions_len % 3 != 0 or
            meta.face_offsets_len > _MESH_MAX_CORNERS + _MESH_MAX_PARTS or
            meta.face_indices_len > _MESH_MAX_CORNERS or
            meta.loose_edges_len > _MESH_MAX_CORNERS * 2 or meta.loose_edges_len % 2 != 0 or
            meta.split_edges_len > _MESH_MAX_CORNERS * 2 or meta.split_edges_len % 2 != 0 or
            meta.uv_frames_len > _MESH_MAX_PARTS * 9 or meta.uv_frames_len % 9 != 0 or
            meta.matrices_len > _MESH_MAX_PARTS * 16 or meta.matrices_len % 16 != 0 or
            meta.programs_len > _MESH_MAX_PARTS * _MESH_PROGRAM_MAX):
        raise NativePreviewError("native mesh-tree returned out-of-bounds metadata")
    total_bytes = (
        meta.part_count * _MESH_PART_SIZE + meta.positions_len * 8 +
        meta.face_offsets_len * 4 + meta.face_indices_len * 4 +
        meta.loose_edges_len * 4 + meta.split_edges_len * 4 +
        meta.uv_frames_len * 8 + meta.matrices_len * 4 + meta.programs_len
    )
    if total_bytes > _MESH_MAX_BYTES:
        raise NativePreviewError("native mesh-tree output exceeds allocation budget")


def build_mesh_part_tree(spec, part_cls, group_cls):
    """Build a preorder `part_cls` array and caller-owned backing buffers via pure_core."""
    global _native_calls
    if C.sizeof(part_cls) != _MESH_PART_SIZE:
        raise NativePreviewError("MeshPart struct size mismatch with pure_core ABI")
    fn = _mesh_tree_binding()
    seen = {id(spec): 0}
    queue = [spec]
    node_inputs, edge_inputs, src_keep = [], [], []
    q = 0
    while q < len(queue):
        node = queue[q]
        q += 1
        if isinstance(node, group_cls):
            offset = len(edge_inputs)
            for child, child_matrix in node.children:
                cid = seen.get(id(child))
                if cid is None:
                    cid = len(queue)
                    if cid >= _MESH_MAX_PARTS:
                        raise PreviewInputError("mesh-tree node count exceeds limit")
                    seen[id(child)] = cid
                    queue.append(child)
                if len(edge_inputs) >= _MESH_MAX_PARTS:
                    raise PreviewInputError("mesh-tree edge count exceeds limit")
                edge = MeshTreeEdgeInput(child_node=cid, has_matrix=0)
                if child_matrix is not None:
                    try:
                        mv = memoryview(child_matrix)
                        if mv.nbytes == 0:
                            raise PreviewInputError("mesh-tree child matrix must have 16 floats")
                        mat_vals = mv.cast("B").cast("f").tolist() if (mv.c_contiguous and mv.format == "f") else _flatten_values(mv.tolist())
                    except TypeError:
                        mat_vals = _flatten_values(child_matrix)
                    if len(mat_vals) != 16:
                        raise PreviewInputError("mesh-tree child matrix must have 16 floats")
                    try:
                        edge.matrix = (C.c_float * 16)(*(float(v) for v in mat_vals))
                    except (TypeError, ValueError, OverflowError) as exc:
                        raise PreviewInputError("mesh-tree child matrix must contain floats") from exc
                    edge.has_matrix = 1
                edge_inputs.append(edge)
            node_inputs.append(MeshTreeNodeInput(flags=1, child_offset=offset, child_count=len(edge_inputs) - offset))
        else:
            pos_ptr, pos_len = _flat_buf(node.positions(), "d", C.c_double, ("d",), 8, src_keep)
            offsets, indices = node.polygons()
            foff_ptr, foff_len = _flat_buf(offsets, "I", C.c_uint32, ("I", "L"), 4, src_keep)
            fidx_ptr, fidx_len = _flat_buf(indices, "I", C.c_uint32, ("I", "L"), 4, src_keep)
            loose_ptr, loose_len = _flat_buf(node._loose, "I", C.c_uint32, ("I", "L"), 4, src_keep)
            split_ptr, split_len = _flat_buf(node.split_edges, "I", C.c_uint32, ("I", "L"), 4, src_keep)
            prog_ptr, prog_len = _flat_buf(node.program, "B", C.c_uint8, ("B",), 1, src_keep)
            uv_ptr, has_uv = None, 0
            if node.uv_frame is not None:
                uv_ptr, uv_len = _flat_buf(node.uv_frame, "d", C.c_double, ("d",), 8, src_keep)
                if uv_len != 9:
                    raise PreviewInputError("mesh-tree uv_frame must contain 9 floats")
                has_uv = 1
            node_inputs.append(MeshTreeNodeInput(
                flags=0, positions=pos_ptr, positions_len=pos_len,
                face_offsets=foff_ptr, face_offsets_len=foff_len,
                face_indices=fidx_ptr, face_indices_len=fidx_len,
                loose_edges=loose_ptr, loose_edges_len=loose_len,
                split_edges=split_ptr, split_edges_len=split_len,
                program=prog_ptr, program_len=prog_len,
                has_uv_frame=has_uv, uv_frame=uv_ptr,
                weld_distance=_scalar(node.params.get("weld_distance", 0.0)),
                sharp_angle=_scalar(node.params.get("sharp_angle", 0.0)),
                dissolve_angle=_scalar(node.params.get("dissolve_angle", 0.0)),
            ))

    nodes_arr = (MeshTreeNodeInput * len(node_inputs))(*node_inputs)
    edges_arr = (MeshTreeEdgeInput * len(edge_inputs))(*edge_inputs) if edge_inputs else None
    meta = MeshTreePacketMeta()
    code = fn(nodes_arr, len(node_inputs), edges_arr, len(edge_inputs), 0,
              C.byref(MeshTreeOutputBuffers()), C.byref(meta))
    if code == -2:
        raise PreviewInputError("native mesh-tree refused invalid, cyclic or malformed input")
    if code != -3:
        raise NativePreviewError(f"native mesh-tree size query protocol status {code}")
    _check_meta(meta)

    parts = (part_cls * meta.part_count)()
    out_pos = (C.c_double * meta.positions_len)() if meta.positions_len else None
    out_foff = (C.c_uint32 * meta.face_offsets_len)() if meta.face_offsets_len else None
    out_fidx = (C.c_uint32 * meta.face_indices_len)() if meta.face_indices_len else None
    out_loose = (C.c_uint32 * meta.loose_edges_len)() if meta.loose_edges_len else None
    out_split = (C.c_uint32 * meta.split_edges_len)() if meta.split_edges_len else None
    out_uv = (C.c_double * meta.uv_frames_len)() if meta.uv_frames_len else None
    out_mat = (C.c_float * meta.matrices_len)() if meta.matrices_len else None
    out_prog = (C.c_uint8 * meta.programs_len)() if meta.programs_len else None
    out_bufs = MeshTreeOutputBuffers(
        parts=C.addressof(parts), parts_cap=meta.part_count,
        positions=C.addressof(out_pos) if out_pos is not None else None, positions_cap=meta.positions_len,
        face_offsets=C.addressof(out_foff) if out_foff is not None else None, face_offsets_cap=meta.face_offsets_len,
        face_indices=C.addressof(out_fidx) if out_fidx is not None else None, face_indices_cap=meta.face_indices_len,
        loose_edges=C.addressof(out_loose) if out_loose is not None else None, loose_edges_cap=meta.loose_edges_len,
        split_edges=C.addressof(out_split) if out_split is not None else None, split_edges_cap=meta.split_edges_len,
        uv_frames=C.addressof(out_uv) if out_uv is not None else None, uv_frames_cap=meta.uv_frames_len,
        matrices=C.addressof(out_mat) if out_mat is not None else None, matrices_cap=meta.matrices_len,
        programs=C.addressof(out_prog) if out_prog is not None else None, programs_cap=meta.programs_len,
    )
    meta2 = MeshTreePacketMeta()
    code2 = fn(nodes_arr, len(node_inputs), edges_arr, len(edge_inputs), 0, C.byref(out_bufs), C.byref(meta2))
    if code2 == -2:
        raise PreviewInputError("native mesh-tree refused input on write pass")
    if code2 != 0:
        raise NativePreviewError(f"native mesh-tree write protocol status {code2}")
    for field, _ in MeshTreePacketMeta._fields_:
        if getattr(meta2, field) != getattr(meta, field):
            raise NativePreviewError("native mesh-tree metadata mismatch between query and write")
    _native_calls += 1
    keep = [parts, out_pos, out_foff, out_fidx, out_loose, out_split, out_uv, out_mat, out_prog]
    return parts, keep
