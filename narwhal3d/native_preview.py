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


_COIL_MAX_ROWS = 2
_COIL_MAX_VALUES = 3 * (2 + 2049)
_coil_cache = None
_native_coil_calls = 0


class CoilPreviewRequest(C.Structure):
    _fields_ = [(n, C.c_double * 3) for n in ("start", "axis_end", "cursor", "plane_xaxis", "plane_yaxis", "plane_zaxis")] + [
        (n, C.c_double) for n in ("vertical_length", "locked_radius", "arg2_scalar", "arg3_scalar", "turns_opt", "pitch_opt")
    ] + [(n, C.c_uint32) for n in ("axis_kind", "coil_mode", "size_mode", "flags")]


class CoilPreviewMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


def _coil_binding():
    global _coil_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _coil_cache is not None and _coil_cache[0] == key:
        return _coil_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _coil_cache is not None and _coil_cache[0] == key:
            return _coil_cache[1]
        try:
            lib = C.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], C.c_uint32
            if ver() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_compute_coil_v1
            fn.argtypes = [C.POINTER(CoilPreviewRequest), C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t, C.POINTER(CoilPreviewMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required coil preview library missing or stale: {path}: {exc}") from exc
        _coil_cache = key, fn
        return fn


def _is_num(v):
    return isinstance(v, (int, float)) and not isinstance(v, bool)


def _is_pt(v):
    return isinstance(v, (tuple, list)) and len(v) == 3 and all(_is_num(c) for c in v)


def coil(args, cursor, plane, cmd=None, spiral=False):
    """Required native Helix/Spiral preview packet; no Python fallback."""
    global _native_coil_calls
    if cmd is None or not args or not _is_pt(args[0]):
        return []
    fn = _coil_binding()
    ak, ae, vl = 0, (0.0, 0.0, 0.0), 0.0
    if len(args) >= 2:
        if getattr(cmd, "_vertical", False) and _is_num(args[1]):
            ak, vl = 1, _scalar(args[1])
        elif _is_pt(args[1]):
            ak, ae = 2, _point(args[1])
    if plane is not None:
        px, py, pz = _point(plane.xaxis), _point(plane.yaxis), _point(plane.zaxis)
    elif ak == 0:
        px, py, pz = (1.0, 0.0, 0.0), (0.0, 1.0, 0.0), (0.0, 0.0, 1.0)
    else:
        raise PreviewInputError("coil preview requires a construction plane")
    mode = getattr(cmd, "_coil_mode", "Turns")
    size = getattr(cmd, "size_mode", "radius")
    if mode not in ("Turns", "Pitch") or size not in ("radius", "diameter"):
        raise PreviewInputError(f"unsupported coil preview mode/size: {mode!r}/{size!r}")
    fl = (1 if spiral else 0) | (2 if getattr(cmd, "_reverse_twist", False) else 0) | (4 if getattr(cmd, "_flat", False) else 0)
    locked = getattr(cmd, "_locked_radius", None) if len(args) == 2 else None
    lv, a2, a3 = (0.0, 0.0, 0.0)
    if locked is not None:
        fl |= 8
        lv = _scalar(locked)
    if spiral and len(args) >= 3 and _is_num(args[2]):
        fl |= 16
        a2 = _scalar(args[2])
        if len(args) >= 4:
            fl |= 32
            a3 = _scalar(args[3])
    opt = getattr(cmd, "opt", None) or {}
    req = CoilPreviewRequest(_point(args[0]), ae, _point(cursor), px, py, pz, vl, lv, a2, a3,
                             _scalar(opt.get("Turns", 10.0)), _scalar(opt.get("Pitch", 1.0)),
                             ak, int(mode == "Pitch"), int(size == "diameter"), fl)
    m1 = CoilPreviewMetadata()
    rc = fn(C.byref(req), None, 0, None, 0, C.byref(m1))
    if rc == -2:
        raise PreviewInputError("native coil preview refused invalid/nonfinite input")
    if rc == 0:
        if m1.rows != 0 or m1.values != 0:
            raise NativePreviewError("native coil preview returned invalid empty metadata")
        _native_coil_calls += 1
        return []
    if rc != -3:
        raise NativePreviewError(f"native coil preview protocol status {rc}")
    if (m1.rows == 0 or m1.rows > _COIL_MAX_ROWS or
            m1.values == 0 or m1.values > _COIL_MAX_VALUES or m1.values % 3 != 0):
        raise NativePreviewError("native coil preview metadata out of bounds")
    pos = array.array("d", bytes(m1.values * 8))
    off = (C.c_size_t * (m1.rows + 1))()
    m2 = CoilPreviewMetadata()
    rc2 = fn(C.byref(req), (C.c_double * m1.values).from_buffer(pos), m1.values, off, m1.rows + 1, C.byref(m2))
    if rc2 == -2:
        raise PreviewInputError("native coil preview refused invalid/nonfinite input")
    if rc2 != 0:
        raise NativePreviewError(f"native coil preview protocol status {rc2}")
    if m2.rows != m1.rows or m2.values != m1.values or (m2.rows == 0) != (m2.values == 0):
        raise NativePreviewError("native coil preview metadata mismatch")
    offs = [int(off[i]) for i in range(m2.rows + 1)]
    if offs[0] != 0 or offs[-1] * 3 != m2.values or any(offs[i] > offs[i + 1] for i in range(m2.rows)):
        raise NativePreviewError("native coil preview returned invalid row offsets")
    rows = [list(zip(pos[offs[i] * 3:offs[i + 1] * 3:3], pos[offs[i] * 3 + 1:offs[i + 1] * 3:3],
                     pos[offs[i] * 3 + 2:offs[i + 1] * 3:3])) for i in range(m2.rows)]
    _native_coil_calls += 1
    return rows
