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


class ExtrusionDescriptorMeta(C.Structure):
    _fields_ = [("key_bytes", C.c_size_t), ("total_controls", C.c_size_t),
                ("total_knots", C.c_size_t), ("rounded_height", C.c_double)]


_MAX_EXTRUSION_PROFILES = 10_000
_MAX_EXTRUSION_CONTROLS = 2_000_000
_MAX_EXTRUSION_KNOTS = 2_000_000
_MAX_EXTRUSION_KEY_BYTES = 128 * 1024 * 1024
_MAX_EXTRUSION_RELOCATE_POINTS = 10_000_000
_extrusion_cache = None
_extrusion_native_calls = 0


def _extrusion_binding():
    global _extrusion_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _extrusion_cache is not None and _extrusion_cache[0] == key:
        return _extrusion_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = (Path(key).expanduser() if key != "<packaged>"
            else Path(__file__).resolve().parent / "native" / name)
    with _lock:
        if _extrusion_cache is not None and _extrusion_cache[0] == key:
            return _extrusion_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            desc_fn = lib.narwhal_pure_core_extrusion_descriptor_v1
            desc_fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t, C.c_uint32, C.c_uint32,
                C.POINTER(C.c_uint32), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_ubyte), C.c_size_t,
                C.POINTER(ExtrusionDescriptorMeta),
            ]
            desc_fn.restype = C.c_int32
            reloc_fn = lib.narwhal_pure_core_extrusion_relocate_points_v1
            reloc_fn.argtypes = [
                C.c_uint32, C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_size_t),
            ]
            reloc_fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(
                f"required extrusion canonical exports missing or stale: {path}: {exc}") from exc
        _extrusion_cache = key, (desc_fn, reloc_fn)
        return _extrusion_cache[1]


def extrusion_display_descriptor(path_start, path_end, path_tangent, cap_count,
                                 extrusion_flags, profile_headers, knots, controls):
    """Compute canonical extrusion display ``(key_bytes, frame13)`` or ``None``."""
    global _extrusion_native_calls
    desc_fn, _reloc_fn = _extrusion_binding()
    if len(profile_headers) % 4 != 0 or len(controls) % 4 != 0:
        raise PreviewInputError("malformed extrusion descriptor header or control stride")
    profile_count = len(profile_headers) // 4
    knot_len = len(knots)
    control_count = len(controls) // 4
    if (profile_count > _MAX_EXTRUSION_PROFILES
            or knot_len > _MAX_EXTRUSION_KNOTS
            or control_count > _MAX_EXTRUSION_CONTROLS):
        raise PreviewInputError("extrusion descriptor input exceeds safety bounds")
    expected_key_bytes = 24 + 16 * profile_count + 8 * knot_len + 32 * control_count
    if expected_key_bytes > _MAX_EXTRUSION_KEY_BYTES:
        raise PreviewInputError("extrusion descriptor key size exceeds safety bounds")
    try:
        cap_u32 = operator.index(cap_count)
        flags_u32 = operator.index(extrusion_flags)
        if not (0 <= cap_u32 <= 0xFFFF_FFFF and 0 <= flags_u32 <= 0xFFFF_FFFF):
            raise PreviewInputError("extrusion cap count or flags out of u32 range")
        path_arr = array.array("d", _point(path_start) + _point(path_end) + _point(path_tangent))
        hdr_arr = array.array("I", (operator.index(v) for v in profile_headers))
        knot_arr = array.array("d", (float(v) for v in knots))
        ctrl_arr = array.array("d", (float(v) for v in controls))
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("malformed extrusion descriptor numeric input") from exc
    frame_arr = array.array("d", bytes(13 * 8))
    key_buf = bytearray(expected_key_bytes)
    meta = ExtrusionDescriptorMeta()
    hdr_ptr = (C.c_uint32 * len(hdr_arr)).from_buffer(hdr_arr) if hdr_arr else None
    knot_ptr = (C.c_double * knot_len).from_buffer(knot_arr) if knot_len else None
    ctrl_ptr = (C.c_double * len(ctrl_arr)).from_buffer(ctrl_arr) if ctrl_arr else None
    code = desc_fn(
        (C.c_double * 9).from_buffer(path_arr), 9,
        cap_u32, flags_u32,
        hdr_ptr, profile_count,
        knot_ptr, knot_len,
        ctrl_ptr, len(ctrl_arr),
        (C.c_double * 13).from_buffer(frame_arr), 13,
        (C.c_ubyte * expected_key_bytes).from_buffer(key_buf), expected_key_bytes,
        C.byref(meta),
    )
    if code == 1:
        _extrusion_native_calls += 1
        return None
    if code == -2:
        raise PreviewInputError("native extrusion descriptor refused malformed or nonfinite input")
    if code != 0:
        raise NativePreviewError(f"native extrusion descriptor protocol status {code}")
    if (meta.key_bytes != expected_key_bytes
            or meta.total_controls != control_count
            or meta.total_knots != knot_len):
        raise NativePreviewError("native extrusion descriptor returned invalid metadata")
    _extrusion_native_calls += 1
    return bytes(key_buf), tuple(frame_arr)


def extrusion_relocate_points(frame, points, *, to_world):
    """Relocate 3D display vertices between world and canonical extrusion frame coordinates."""
    global _extrusion_native_calls
    _desc_fn, reloc_fn = _extrusion_binding()
    if len(frame) != 13:
        raise PreviewInputError("extrusion frame must contain 13 values")
    point_count = len(points)
    if point_count > _MAX_EXTRUSION_RELOCATE_POINTS:
        raise PreviewInputError("extrusion vertex count exceeds safety bounds")
    frame_arr = array.array("d", (float(v) for v in frame))
    flat_in = array.array("d")
    for p in points:
        flat_in.extend(_point(p))
    flat_out = array.array("d", bytes(point_count * 24))
    out_count = C.c_size_t()
    in_ptr = (C.c_double * (point_count * 3)).from_buffer(flat_in) if point_count else None
    out_ptr = (C.c_double * (point_count * 3)).from_buffer(flat_out) if point_count else None
    code = reloc_fn(
        1 if to_world else 0,
        (C.c_double * 13).from_buffer(frame_arr), 13,
        in_ptr, point_count,
        out_ptr, point_count,
        C.byref(out_count),
    )
    if code == -2:
        raise PreviewInputError("native extrusion relocation refused malformed or nonfinite input")
    if code != 0:
        raise NativePreviewError(f"native extrusion relocation protocol status {code}")
    if out_count.value != point_count:
        raise NativePreviewError("native extrusion relocation returned unexpected point count")
    _extrusion_native_calls += 1
    return tuple(zip(flat_out[0::3], flat_out[1::3], flat_out[2::3]))
