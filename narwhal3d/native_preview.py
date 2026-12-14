"""Required display sampler ABI. Python owns ctypes and arbitrary plane callbacks only.

Safety correction: malformed/nonfinite inputs, segment counts outside 1..100000,
and nonfinite computed coordinates are explicitly refused. No Python math replay.
"""
import array
import ctypes as C
import math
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


_EXACT_MAX_DEGREE = 31
_EXACT_MAX_CURVE_CVS = 1 << 20
_EXACT_MAX_SURFACE_CVS = 1 << 22
_EXACT_MAX_LOOPS = 1 << 16
_EXACT_MAX_TRIMS = 1 << 20
_EXACT_MAX_SIZE_T = C.c_size_t(-1).value
_EXACT_STATUS_CAPACITY = -11
_NUMERIC_MV_FORMATS = frozenset("dfehHiIlLqQnN")
_EXACT_INPUT_ERRORS = {
    -2: "invalid NURBS degree",
    -3: "inconsistent NURBS control grid",
    -4: "invalid NURBS knot vector",
    -5: "nonfinite NURBS input coordinate or knot",
    -6: "zero, negative, or nonfinite NURBS weight",
    -7: "nonfinite dehomogenized NURBS pole",
    -8: "invalid boolean flag",
    -9: "invalid B-Rep trim edge reference or loop count",
    -10: "NURBS payload exceeds native resource limits",
}


class CurveAdmissionMetadata(C.Structure):
    _fields_ = [("pole_doubles", C.c_size_t), ("weight_count", C.c_size_t),
                ("knot_count", C.c_size_t), ("degree", C.c_uint32),
                ("periodic", C.c_uint8), ("rational", C.c_uint8),
                ("_reserved", C.c_uint8 * 2)]


class CurveAdmissionInput(C.Structure):
    _fields_ = [("degree", C.c_uint32), ("rational", C.c_uint8),
                ("periodic", C.c_uint8), ("_reserved", C.c_uint8 * 2),
                ("controls", C.POINTER(C.c_double)), ("controls_len", C.c_size_t),
                ("knots", C.POINTER(C.c_double)), ("knots_len", C.c_size_t)]


class CurveAdmissionOutput(C.Structure):
    _fields_ = [("poles", C.POINTER(C.c_double)), ("poles_cap", C.c_size_t),
                ("weights", C.POINTER(C.c_double)), ("weights_cap", C.c_size_t),
                ("knots", C.POINTER(C.c_double)), ("knots_cap", C.c_size_t)]


class FaceAdmissionMetadata(C.Structure):
    _fields_ = [("pole_doubles", C.c_size_t), ("weight_count", C.c_size_t),
                ("knots_u_count", C.c_size_t), ("knots_v_count", C.c_size_t),
                ("count_u", C.c_size_t), ("count_v", C.c_size_t),
                ("loop_count", C.c_size_t), ("trim_count", C.c_size_t),
                ("degree_u", C.c_uint32), ("degree_v", C.c_uint32),
                ("face_reversed", C.c_uint8), ("rational", C.c_uint8),
                ("_reserved", C.c_uint8 * 2)]


class FaceAdmissionInput(C.Structure):
    _fields_ = [("degree_u", C.c_uint32), ("degree_v", C.c_uint32),
                ("rational", C.c_uint8), ("face_reversed", C.c_uint8),
                ("_reserved", C.c_uint8 * 2), ("count_u", C.c_size_t),
                ("count_v", C.c_size_t), ("edge_count", C.c_size_t),
                ("controls", C.POINTER(C.c_double)), ("controls_len", C.c_size_t),
                ("knots_u", C.POINTER(C.c_double)), ("knots_u_len", C.c_size_t),
                ("knots_v", C.POINTER(C.c_double)), ("knots_v_len", C.c_size_t),
                ("loop_outer", C.POINTER(C.c_uint8)),
                ("loop_trim_counts", C.POINTER(C.c_size_t)),
                ("loop_count", C.c_size_t),
                ("trim_edge_indices", C.POINTER(C.c_int64)),
                ("trim_reversed", C.POINTER(C.c_uint8)),
                ("trim_count", C.c_size_t)]


class FaceAdmissionOutput(C.Structure):
    _fields_ = [("poles", C.POINTER(C.c_double)), ("poles_cap", C.c_size_t),
                ("weights", C.POINTER(C.c_double)), ("weights_cap", C.c_size_t),
                ("knots_u", C.POINTER(C.c_double)), ("knots_u_cap", C.c_size_t),
                ("knots_v", C.POINTER(C.c_double)), ("knots_v_cap", C.c_size_t),
                ("loop_offsets", C.POINTER(C.c_size_t)),
                ("loop_offsets_cap", C.c_size_t),
                ("loop_outer", C.POINTER(C.c_uint8)),
                ("loop_outer_cap", C.c_size_t),
                ("trim_edge_indices", C.POINTER(C.c_int64)),
                ("trim_edge_indices_cap", C.c_size_t),
                ("trim_reversed", C.POINTER(C.c_uint8)),
                ("trim_reversed_cap", C.c_size_t)]


_exact_admission_cache = None
_exact_admission_calls = 0


def _exact_admission_binding():
    global _exact_admission_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _exact_admission_cache is not None and _exact_admission_cache[0] == key:
        return _exact_admission_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _exact_admission_cache is not None and _exact_admission_cache[0] == key:
            return _exact_admission_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required exact-admission ABI version mismatch")
            curve_fn = lib.narwhal_pure_core_exact_admission_curve_v1
            curve_fn.argtypes = [C.POINTER(CurveAdmissionInput),
                                 C.POINTER(CurveAdmissionOutput),
                                 C.POINTER(CurveAdmissionMetadata)]
            curve_fn.restype = C.c_int32
            face_fn = lib.narwhal_pure_core_exact_admission_face_v1
            face_fn.argtypes = [C.POINTER(FaceAdmissionInput),
                                C.POINTER(FaceAdmissionOutput),
                                C.POINTER(FaceAdmissionMetadata)]
            face_fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required exact-admission library missing or stale: {path}: {exc}") from exc
        pair = (curve_fn, face_fn)
        _exact_admission_cache = key, pair
        return pair


def _f64_array(seq):
    try:
        if isinstance(seq, memoryview):
            if seq.nbytes == 0:
                return array.array("d")
            if seq.format == "d" and seq.c_contiguous:
                return array.array("d", seq.cast("B").cast("d"))
            if seq.ndim != 1 or seq.format not in _NUMERIC_MV_FORMATS:
                raise PreviewInputError("exact admission expects real numeric arrays")
            return array.array("d", seq)
        return array.array("d", seq)
    except PreviewInputError:
        raise
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("exact admission expects real numeric arrays") from exc


def _buf_ptr(buf, ctype):
    return (ctype * len(buf)).from_buffer(buf) if len(buf) else None


def _raise_exact_status(code):
    if code in _EXACT_INPUT_ERRORS:
        raise PreviewInputError(f"exact admission rejected: {_EXACT_INPUT_ERRORS[code]}")
    raise NativePreviewError(f"exact admission protocol status {code}")


def exact_admission_curve(degree, rational, periodic, controls, knots):
    """Dehomogenize and validate a NURBS curve payload via native pure_core."""
    global _exact_admission_calls
    curve_fn, _ = _exact_admission_binding()
    try:
        deg = operator.index(degree)
    except TypeError as exc:
        raise PreviewInputError("exact admission curve degree must be an integer") from exc
    if not 1 <= deg <= _EXACT_MAX_DEGREE:
        raise PreviewInputError("exact admission rejected: invalid NURBS degree")
    ctrl_arr = _f64_array(controls)
    knot_arr = _f64_array(knots)
    inp = CurveAdmissionInput(
        degree=deg, rational=1 if rational else 0, periodic=1 if periodic else 0,
        controls=_buf_ptr(ctrl_arr, C.c_double), controls_len=len(ctrl_arr),
        knots=_buf_ptr(knot_arr, C.c_double), knots_len=len(knot_arr),
    )
    meta = CurveAdmissionMetadata()
    code = curve_fn(C.byref(inp), C.byref(CurveAdmissionOutput()), C.byref(meta))
    if code != _EXACT_STATUS_CAPACITY:
        _raise_exact_status(code)
    if (meta.weight_count > _EXACT_MAX_CURVE_CVS or
            meta.pole_doubles != meta.weight_count * 3 or
            meta.knot_count != len(knot_arr) or meta.degree != deg):
        raise NativePreviewError("exact admission curve returned invalid output metadata")
    poles_arr = array.array("d", bytes(meta.pole_doubles * 8))
    weights_arr = array.array("d", bytes(meta.weight_count * 8))
    knots_arr = array.array("d", bytes(meta.knot_count * 8))
    out = CurveAdmissionOutput(
        poles=_buf_ptr(poles_arr, C.c_double), poles_cap=len(poles_arr),
        weights=_buf_ptr(weights_arr, C.c_double), weights_cap=len(weights_arr),
        knots=_buf_ptr(knots_arr, C.c_double), knots_cap=len(knots_arr),
    )
    meta2 = CurveAdmissionMetadata()
    code = curve_fn(C.byref(inp), C.byref(out), C.byref(meta2))
    if code != 0:
        _raise_exact_status(code)
    if (meta2.pole_doubles != meta.pole_doubles or meta2.weight_count != meta.weight_count or
            meta2.knot_count != meta.knot_count or meta2.degree != deg):
        raise NativePreviewError("exact admission curve pass-2 metadata mismatch")
    poles = [[poles_arr[i], poles_arr[i + 1], poles_arr[i + 2]]
             for i in range(0, meta2.pole_doubles, 3)]
    _exact_admission_calls += 1
    return {"ctype": "nurbs", "degree": int(meta2.degree), "poles": poles,
            "weights": list(weights_arr), "knots": list(knots_arr),
            "periodic": bool(meta2.periodic)}


def exact_admission_face(degree_u, degree_v, count_u, count_v, rational, face_reversed,
                         edge_count, controls, knots_u, knots_v,
                         loop_outer, loop_trim_counts, trim_edge_indices, trim_reversed):
    """Dehomogenize and validate a NURBS B-Rep face payload via native pure_core."""
    global _exact_admission_calls
    _, face_fn = _exact_admission_binding()
    try:
        du, dv = operator.index(degree_u), operator.index(degree_v)
        cu, cv = operator.index(count_u), operator.index(count_v)
        ec = operator.index(edge_count)
        ltc = [operator.index(v) for v in loop_trim_counts]
        tei = array.array("q", (operator.index(v) for v in trim_edge_indices))
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("exact admission face expects integer counts and edge indices") from exc
    if not (1 <= du <= _EXACT_MAX_DEGREE and 1 <= dv <= _EXACT_MAX_DEGREE):
        raise PreviewInputError("exact admission rejected: invalid NURBS degree")
    if cu < 0 or cv < 0 or ec < 0 or any(v < 0 for v in ltc):
        raise PreviewInputError("exact admission rejected: negative grid or loop count")
    if (cu > _EXACT_MAX_SURFACE_CVS or cv > _EXACT_MAX_SURFACE_CVS or
            ec > _EXACT_MAX_SIZE_T or len(ltc) > _EXACT_MAX_LOOPS or
            any(v > _EXACT_MAX_TRIMS for v in ltc)):
        raise PreviewInputError("exact admission rejected: NURBS payload exceeds native resource limits")
    if len(loop_outer) != len(ltc) or len(tei) != len(trim_reversed):
        raise PreviewInputError("exact admission rejected: invalid B-Rep trim edge reference or loop count")
    ctrl_arr = _f64_array(controls)
    ku_arr = _f64_array(knots_u)
    kv_arr = _f64_array(knots_v)
    lo_arr = bytearray(1 if v else 0 for v in loop_outer)
    tr_arr = bytearray(1 if v else 0 for v in trim_reversed)
    ltc_buf = (C.c_size_t * len(ltc))(*ltc) if ltc else None
    inp = FaceAdmissionInput(
        degree_u=du, degree_v=dv, rational=1 if rational else 0,
        face_reversed=1 if face_reversed else 0, count_u=cu, count_v=cv, edge_count=ec,
        controls=_buf_ptr(ctrl_arr, C.c_double), controls_len=len(ctrl_arr),
        knots_u=_buf_ptr(ku_arr, C.c_double), knots_u_len=len(ku_arr),
        knots_v=_buf_ptr(kv_arr, C.c_double), knots_v_len=len(kv_arr),
        loop_outer=_buf_ptr(lo_arr, C.c_uint8), loop_trim_counts=ltc_buf, loop_count=len(lo_arr),
        trim_edge_indices=_buf_ptr(tei, C.c_int64), trim_reversed=_buf_ptr(tr_arr, C.c_uint8),
        trim_count=len(tei),
    )
    meta = FaceAdmissionMetadata()
    code = face_fn(C.byref(inp), C.byref(FaceAdmissionOutput()), C.byref(meta))
    if code != _EXACT_STATUS_CAPACITY:
        _raise_exact_status(code)
    if (meta.weight_count > _EXACT_MAX_SURFACE_CVS or
            meta.count_u != cu or meta.count_v != cv or
            meta.weight_count != cu * cv or meta.pole_doubles != meta.weight_count * 3 or
            meta.knots_u_count != len(ku_arr) or meta.knots_v_count != len(kv_arr) or
            meta.loop_count > _EXACT_MAX_LOOPS or meta.trim_count > _EXACT_MAX_TRIMS or
            meta.loop_count != len(lo_arr) or meta.trim_count != len(tei)):
        raise NativePreviewError("exact admission face returned invalid output metadata")
    poles_arr = array.array("d", bytes(meta.pole_doubles * 8))
    weights_arr = array.array("d", bytes(meta.weight_count * 8))
    out_ku = array.array("d", bytes(meta.knots_u_count * 8))
    out_kv = array.array("d", bytes(meta.knots_v_count * 8))
    out_offsets = (C.c_size_t * (meta.loop_count + 1))()
    out_outer = bytearray(meta.loop_count)
    out_tr_idx = array.array("q", bytes(meta.trim_count * 8))
    out_tr_rev = bytearray(meta.trim_count)
    out = FaceAdmissionOutput(
        poles=_buf_ptr(poles_arr, C.c_double), poles_cap=len(poles_arr),
        weights=_buf_ptr(weights_arr, C.c_double), weights_cap=len(weights_arr),
        knots_u=_buf_ptr(out_ku, C.c_double), knots_u_cap=len(out_ku),
        knots_v=_buf_ptr(out_kv, C.c_double), knots_v_cap=len(out_kv),
        loop_offsets=out_offsets, loop_offsets_cap=len(out_offsets),
        loop_outer=_buf_ptr(out_outer, C.c_uint8), loop_outer_cap=len(out_outer),
        trim_edge_indices=_buf_ptr(out_tr_idx, C.c_int64), trim_edge_indices_cap=len(out_tr_idx),
        trim_reversed=_buf_ptr(out_tr_rev, C.c_uint8), trim_reversed_cap=len(out_tr_rev),
    )
    meta2 = FaceAdmissionMetadata()
    code = face_fn(C.byref(inp), C.byref(out), C.byref(meta2))
    if code != 0:
        _raise_exact_status(code)
    if (meta2.pole_doubles != meta.pole_doubles or meta2.weight_count != meta.weight_count or
            meta2.knots_u_count != meta.knots_u_count or meta2.knots_v_count != meta.knots_v_count or
            meta2.degree_u != du or meta2.degree_v != dv or
            meta2.loop_count != meta.loop_count or meta2.trim_count != meta.trim_count or
            out_offsets[0] != 0 or out_offsets[meta2.loop_count] != meta2.trim_count):
        raise NativePreviewError("exact admission face pass-2 metadata mismatch")
    poles, weights = [], []
    for i in range(cu):
        pbase = i * cv * 3
        wbase = i * cv
        poles.append([[poles_arr[pbase + j * 3], poles_arr[pbase + j * 3 + 1],
                       poles_arr[pbase + j * 3 + 2]] for j in range(cv)])
        weights.append(list(weights_arr[wbase:wbase + cv]))
    loops = []
    for li in range(meta2.loop_count):
        start, stop = out_offsets[li], out_offsets[li + 1]
        if start > stop or stop > meta2.trim_count:
            raise NativePreviewError("exact admission face returned invalid loop offsets")
        loops.append({"outer": bool(out_outer[li]),
                      "trims": [[int(out_tr_idx[t]), bool(out_tr_rev[t])]
                                for t in range(start, stop)]})
    _exact_admission_calls += 1
    return {"surface": {"degree_u": int(meta2.degree_u), "degree_v": int(meta2.degree_v),
                        "poles": poles, "weights": weights,
                        "knots_u": list(out_ku), "knots_v": list(out_kv)},
            "reversed": bool(meta2.face_reversed), "loops": loops}


class ArrayMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


ARRAY_STAGE_NONE = 0
ARRAY_STAGE_ACCEPT = 1
_ARRAY_MAX_ROWS = 200_000
_ARRAY_MAX_VALUES = 12_000_000
_array_cache = None


def _array_binding():
    global _array_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _array_cache is not None and _array_cache[0] == key:
        return _array_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _array_cache is not None and _array_cache[0] == key:
            return _array_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_array_v1
            fn.argtypes = [
                C.c_uint32,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(ArrayMetadata),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _array_cache = key, fn
        return fn


def array_repeated_wires(wires, offsets, stage=ARRAY_STAGE_ACCEPT):
    global _native_calls
    fn = _array_binding()
    try:
        stage_u32 = operator.index(stage)
    except TypeError as exc:
        raise PreviewInputError("array preview stage must be an integer") from exc
    if not 0 <= stage_u32 <= 0xFFFFFFFF:
        raise PreviewInputError("array preview stage out of range")
    wire_vals = array.array("d")
    wire_offs = [0]
    pts_total = 0
    for wire in wires:
        count = 0
        for p in wire:
            wire_vals.extend(_point(p))
            count += 1
        pts_total += count
        wire_offs.append(pts_total)
    off_vals = array.array("d")
    for d in offsets:
        off_vals.extend(_point(d))
    wv_buf = (C.c_double * len(wire_vals)).from_buffer(wire_vals) if wire_vals else None
    wo_buf = (C.c_size_t * len(wire_offs))(*wire_offs) if len(wire_offs) > 1 else None
    wo_len = len(wire_offs) if len(wire_offs) > 1 else 0
    off_buf = (C.c_double * len(off_vals)).from_buffer(off_vals) if off_vals else None
    meta = ArrayMetadata()
    code = fn(stage_u32, wv_buf, len(wire_vals), wo_buf, wo_len, off_buf, len(off_vals),
              None, 0, None, 0, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native array preview refused nonfinite, malformed or excessive input/output")
    if code == 0:
        if meta.rows != 0 or meta.values != 0:
            raise NativePreviewError("native array preview returned non-empty metadata on zero-capacity query")
        _native_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native array preview protocol status {code}")
    if (meta.rows == 0 or meta.rows > _ARRAY_MAX_ROWS or
            meta.values > _ARRAY_MAX_VALUES or meta.values % 3 != 0):
        raise NativePreviewError("native array preview returned out-of-bounds metadata")
    out_vals = array.array("d", bytes(meta.values * 8))
    out_rows = (C.c_size_t * (meta.rows + 1))()
    meta2 = ArrayMetadata()
    code = fn(stage_u32, wv_buf, len(wire_vals), wo_buf, wo_len, off_buf, len(off_vals),
              (C.c_double * meta.values).from_buffer(out_vals), meta.values,
              out_rows, meta.rows + 1, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native array preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native array preview protocol status {code}")
    if meta2.rows != meta.rows or meta2.values != meta.values:
        raise NativePreviewError("native array preview metadata mismatch between passes")
    if (meta2.rows == 0 and meta2.values != 0) or out_rows[0] != 0 or out_rows[meta2.rows] * 3 != meta2.values:
        raise NativePreviewError("native array preview returned invalid row offsets")
    rows, prev = [], 0
    for i in range(1, meta2.rows + 1):
        end = out_rows[i]
        if end < prev:
            raise NativePreviewError("native array preview returned non-monotonic row offsets")
        s, e = prev * 3, end * 3
        rows.append(list(zip(out_vals[s:e:3], out_vals[s + 1:e:3], out_vals[s + 2:e:3])))
        prev = end
    _native_calls += 1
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


class TruncatedConeMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t),
                ("offsets_len", C.c_size_t)]


_tcone_cache = None


def _tcone_binding():
    global _tcone_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _tcone_cache is not None and _tcone_cache[0] == key:
        return _tcone_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _tcone_cache is not None and _tcone_cache[0] == key:
            return _tcone_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_truncatedcone_v1
            fn.argtypes = [C.c_uint32, C.POINTER(C.c_double), C.c_size_t,
                           C.c_size_t, C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t,
                           C.POINTER(TruncatedConeMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _tcone_cache = key, fn
        return fn


def truncatedcone(args, cursor, plane, segments):
    global _native_calls
    fn = _tcone_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    stage = min(3, len(args))
    if stage < 1:
        return []
    r1 = _scalar(args[1]) if stage >= 2 else 0.0
    h = _scalar(args[2]) if stage >= 3 else 0.0
    values = array.array("d", _point(args[0]) + _point(cursor) +
                         _point(plane.xaxis) + _point(plane.yaxis) +
                         _point(plane.zaxis) + (r1, h))
    pos_cap = (2 * (n + 1) + 8) * 3
    off_cap = 7
    positions = array.array("d", bytes(pos_cap * 8))
    offsets = (C.c_size_t * off_cap)()
    meta = TruncatedConeMetadata()
    code = fn(stage, (C.c_double * len(values)).from_buffer(values), len(values),
              n, (C.c_double * pos_cap).from_buffer(positions), pos_cap,
              offsets, off_cap, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native preview protocol status {code}")
    want_off = 0 if meta.rows == 0 else meta.rows + 1
    if (meta.rows > 6 or meta.values > pos_cap or meta.offsets_len != want_off
            or (meta.rows == 0 and meta.values != 0)):
        raise NativePreviewError("native preview returned invalid output metadata")
    rows = []
    if meta.rows:
        if offsets[0] != 0 or offsets[meta.rows] * 3 != meta.values:
            raise NativePreviewError("native preview returned invalid row offsets")
        for i in range(meta.rows):
            a, b = offsets[i], offsets[i + 1]
            if b < a:
                raise NativePreviewError("native preview returned non-monotonic row offsets")
            start, stop = a * 3, b * 3
            rows.append(list(zip(positions[start:stop:3],
                                 positions[start + 1:stop:3],
                                 positions[start + 2:stop:3])))
    _native_calls += 1
    return rows


class CurvePacketMetadata(C.Structure):
    _fields_ = [("position_values", C.c_size_t), ("row_count", C.c_size_t),
                ("row_offsets_len", C.c_size_t)]


_curve_packet_cache = None


def _curve_packet_binding():
    global _curve_packet_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _curve_packet_cache is not None and _curve_packet_cache[0] == key:
        return _curve_packet_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _curve_packet_cache is not None and _curve_packet_cache[0] == key:
            return _curve_packet_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_curve_packet_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_double),
                           C.c_int32, C.c_uint32, C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t, C.POINTER(CurvePacketMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required curve preview library missing or stale: {path}: {exc}") from exc
        _curve_packet_cache = key, fn
        return fn


def curve_packet(args, cursor, max_degree=3, per_span=12):
    """Required Rust Curve command-shape preview packet; Python owns ctypes marshalling only."""
    global _native_calls
    fn = _curve_packet_binding()
    pts = []
    for item in (args or ()):
        if (isinstance(item, (tuple, list)) and len(item) == 3 and
                all(isinstance(c, (int, float)) for c in item)):
            if len(pts) >= 99999:
                raise PreviewInputError("curve preview exceeds 99999 picks")
            pts.append(_point(item))
    cur = array.array("d", _point(cursor))
    try:
        deg = operator.index(max_degree)
        span = operator.index(per_span)
    except TypeError as exc:
        raise PreviewInputError("curve degree/per_span must be integers") from exc
    if span < 0 or span > 1024:
        raise PreviewInputError("curve preview per_span must be in 0..1024")
    deg_c = max(-2147483648, min(deg, 2147483647))
    picks_buf = array.array("d", (v for p in pts for v in p))
    picks_ptr = (C.c_double * len(picks_buf)).from_buffer(picks_buf) if picks_buf else None
    cur_ptr = (C.c_double * 3).from_buffer(cur)
    meta = CurvePacketMetadata()
    code = fn(picks_ptr, len(pts), cur_ptr, deg_c, span, None, 0, None, 0, C.byref(meta))
    if code == 0 and meta.row_count == 0 and meta.position_values == 0 and meta.row_offsets_len == 0:
        _native_calls += 1
        return []
    if code == -2:
        raise PreviewInputError("native curve preview refused nonfinite, malformed or excessive input")
    if (code != -3 or meta.row_count == 0 or meta.row_offsets_len != meta.row_count + 1 or
            not 0 < meta.position_values <= 3000000 or meta.position_values % 3):
        raise NativePreviewError(f"native curve preview size protocol failure: {code}")
    pos = array.array("d", bytes(meta.position_values * 8))
    offs = (C.c_size_t * meta.row_offsets_len)()
    req_pos, req_offs, req_rows = meta.position_values, meta.row_offsets_len, meta.row_count
    code = fn(picks_ptr, len(pts), cur_ptr, deg_c, span,
              (C.c_double * req_pos).from_buffer(pos), req_pos,
              offs, req_offs, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native curve preview produced nonfinite output")
    if (code != 0 or meta.position_values != req_pos or
            meta.row_offsets_len != req_offs or meta.row_count != req_rows):
        raise NativePreviewError(f"native curve preview output protocol failure: {code}")
    rows = []
    for i in range(req_rows):
        s, e = offs[i] * 3, offs[i + 1] * 3
        if s > e or e > req_pos:
            raise NativePreviewError("native curve preview returned invalid row offsets")
        rows.append(list(zip(pos[s:e:3], pos[s + 1:e:3], pos[s + 2:e:3])))
    _native_calls += 1
    return rows


class PyramidMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t),
                ("offsets_len", C.c_size_t)]


_pyramid_cache = None


def _pyramid_binding():
    global _pyramid_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _pyramid_cache is not None and _pyramid_cache[0] == key:
        return _pyramid_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _pyramid_cache is not None and _pyramid_cache[0] == key:
            return _pyramid_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_pyramid_v1
            fn.argtypes = [
                C.c_uint32, C.c_size_t, C.c_uint32,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(PyramidMetadata),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _pyramid_cache = key, fn
        return fn


def pyramid(stage, plane, center, cursor, sides, *, inscribed=True,
            locked_radius=None, settled_radius=0.0, corner=None):
    global _native_calls
    fn = _pyramid_binding()
    try:
        n = operator.index(sides)
    except TypeError as exc:
        raise PreviewInputError("pyramid sides must be an integer") from exc
    if not 3 <= n <= 10000:
        raise PreviewInputError("pyramid sides must be in 3..10000")
    has_locked = stage == 1 and locked_radius is not None
    has_corner = corner is not None
    flags = (1 if inscribed else 0) | (2 if has_locked else 0) | (4 if has_corner else 0)
    data = (
        _point(center) + _point(plane.xaxis) + _point(plane.yaxis) + _point(plane.zaxis) +
        _point(cursor) + (_point(corner) if has_corner else (0.0, 0.0, 0.0)) +
        (_scalar(locked_radius) if has_locked else _scalar(settled_radius),)
    )
    values = array.array("d", data)
    buf = (C.c_double * 19).from_buffer(values)
    meta = PyramidMetadata()
    code = fn(stage, n, flags, buf, 19, None, 0, None, 0, C.byref(meta))
    if code == 0 and meta.rows == 0 and meta.values == 0 and meta.offsets_len == 0:
        _native_calls += 1
        return []
    if code == -2:
        raise PreviewInputError("native pyramid preview refused invalid or nonfinite input")
    if code != -3:
        raise NativePreviewError(f"native pyramid preview protocol status {code}")
    if meta.rows > n + 1 or meta.offsets_len != meta.rows + 1 or meta.values > 3 * (3 * n + 1):
        raise NativePreviewError("native pyramid preview returned invalid size metadata")
    expected = (meta.values, meta.rows, meta.offsets_len)
    pos = array.array("d", bytes(meta.values * 8))
    offs = (C.c_size_t * meta.offsets_len)()
    code = fn(stage, n, flags, buf, 19, (C.c_double * meta.values).from_buffer(pos),
              meta.values, offs, meta.offsets_len, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native pyramid preview refused invalid or nonfinite input")
    if code != 0:
        raise NativePreviewError(f"native pyramid preview protocol status {code}")
    if (meta.values, meta.rows, meta.offsets_len) != expected:
        raise NativePreviewError("native pyramid preview returned inconsistent write metadata")
    if offs[0] != 0 or offs[meta.rows] * 3 != meta.values:
        raise NativePreviewError("native pyramid preview returned invalid row offsets")
    rows = []
    for i in range(meta.rows):
        if offs[i + 1] < offs[i]:
            raise NativePreviewError("native pyramid preview returned non-monotonic row offsets")
        a, b = offs[i] * 3, offs[i + 1] * 3
        rows.append(list(zip(pos[a:b:3], pos[a + 1:b:3], pos[a + 2:b:3])))
    _native_calls += 1
    return rows


class TubeMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t),
                ("offsets", C.c_size_t)]


_tube_cache = None


def _tube_binding():
    global _tube_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _tube_cache is not None and _tube_cache[0] == key:
        return _tube_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _tube_cache is not None and _tube_cache[0] == key:
            return _tube_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_tube_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.c_size_t, C.c_uint32,
                           C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t,
                           C.POINTER(TubeMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required tube preview library missing or stale: {path}: {exc}") from exc
        _tube_cache = key, fn
        return fn


def tube(args, cursor, plane, segments):
    global _native_calls
    if not args:
        return []
    fn = _tube_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    stage = min(3, len(args))
    r1 = _scalar(args[1]) if stage >= 2 else 0.0
    r2 = _scalar(args[2]) if stage >= 3 else 0.0
    data = (_point(args[0]) + _point(plane.xaxis) + _point(plane.yaxis) +
            _point(plane.zaxis) + _point(cursor) + (r1, r2))
    values = array.array("d", data)
    pos_cap = 3 * (4 * (n + 1) + 16)
    off_cap = 13
    output = array.array("d", bytes(pos_cap * 8))
    offsets = (C.c_size_t * off_cap)()
    meta = TubeMetadata()
    code = fn((C.c_double * 17).from_buffer(values), 17, n, stage,
              (C.c_double * pos_cap).from_buffer(output), pos_cap,
              offsets, off_cap, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native tube preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native tube preview protocol status {code}")
    expected_offsets = 0 if meta.rows == 0 else meta.rows + 1
    if (meta.rows > 12 or meta.values > pos_cap or meta.offsets != expected_offsets or
            meta.offsets > off_cap):
        raise NativePreviewError("native tube preview returned invalid output metadata")
    if meta.rows > 0:
        if offsets[0] != 0 or offsets[meta.rows] * 3 != meta.values:
            raise NativePreviewError("native tube preview returned invalid row offsets")
        for i in range(meta.rows):
            if offsets[i] > offsets[i + 1]:
                raise NativePreviewError("native tube preview returned non-monotonic row offsets")
    rows = []
    for i in range(meta.rows):
        start, stop = offsets[i] * 3, offsets[i + 1] * 3
        rows.append(list(zip(output[start:stop:3], output[start + 1:stop:3], output[start + 2:stop:3])))
    _native_calls += 1
    return rows


class SrfPtMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t),
                ("offsets_len", C.c_size_t)]


_srfpt_cache = None


def _srfpt_binding():
    global _srfpt_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _srfpt_cache is not None and _srfpt_cache[0] == key:
        return _srfpt_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _srfpt_cache is not None and _srfpt_cache[0] == key:
            return _srfpt_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_srfpt_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_double), C.POINTER(C.c_double),
                           C.c_size_t, C.POINTER(C.c_size_t), C.c_size_t,
                           C.POINTER(SrfPtMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required srfpt preview library missing or stale: {path}: {exc}") from exc
        _srfpt_cache = key, fn
        return fn


def srfpt(points, cursor):
    """Display-only SrfPt staged boundary packet; required Rust owns stage closure."""
    global _native_calls
    fn = _srfpt_binding()
    pts = list(points or ())
    if len(pts) > 1024:
        raise PreviewInputError("srfpt preview pick count exceeds bound")
    cur = _point(cursor)
    flat = array.array("d", (c for p in pts for c in _point(p)))
    cur_buf = (C.c_double * 3)(*cur)
    picks_ptr = (C.c_double * len(flat)).from_buffer(flat) if flat else None
    pos = (C.c_double * 15)()
    offsets = (C.c_size_t * 2)()
    meta = SrfPtMetadata()
    code = fn(picks_ptr, len(pts), cur_buf, pos, 15, offsets, 2, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native srfpt preview refused nonfinite, malformed or excessive input")
    if code != 0:
        raise NativePreviewError(f"native srfpt preview protocol status {code}")
    if meta.rows == 0:
        if meta.values != 0 or meta.offsets_len != 0:
            raise NativePreviewError("native srfpt preview returned invalid empty metadata")
        _native_calls += 1
        return []
    if (meta.rows != 1 or meta.offsets_len != 2 or meta.values > 15 or
            offsets[0] != 0 or offsets[1] * 3 != meta.values):
        raise NativePreviewError("native srfpt preview returned invalid output metadata")
    row = [(pos[i], pos[i + 1], pos[i + 2]) for i in range(0, meta.values, 3)]
    _native_calls += 1
    return [row]


class TorusPacketMeta(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_torus_cache = None


def _torus_binding():
    global _torus_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _torus_cache is not None and _torus_cache[0] == key:
        return _torus_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _torus_cache is not None and _torus_cache[0] == key:
            return _torus_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_torus_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.c_size_t,
                           C.c_uint32, C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t,
                           C.POINTER(TorusPacketMeta)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required torus preview library missing or stale: {path}: {exc}") from exc
        _torus_cache = key, fn
        return fn


def torus(args, cursor, plane, segments):
    """Required native Torus wire preview packet via ctypes."""
    global _native_calls
    fn = _torus_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    stage = min(3, len(args))
    center = _point(args[0]) if stage >= 1 else (0.0, 0.0, 0.0)
    major = _scalar(args[1]) if stage >= 2 else 0.0
    minor = _scalar(args[2]) if stage >= 3 else 0.0
    data = array.array("d", center + _point(cursor) + _point(plane.xaxis) +
                       _point(plane.yaxis) + _point(plane.zaxis) + (major, minor))
    in_buf = (C.c_double * 17).from_buffer(data)
    meta = TorusPacketMeta()
    pos_cap = 0 if (stage == 0 or n > 1024) else (1 if stage == 1 else 9) * (n + 1) * 3
    off_cap = 0 if pos_cap == 0 else (2 if stage == 1 else 10)
    positions = array.array("d", bytes(pos_cap * 8)) if pos_cap else None
    offsets = (C.c_size_t * off_cap)() if off_cap else None
    code = fn(in_buf, 17, n, stage,
              (C.c_double * pos_cap).from_buffer(positions) if pos_cap else None, pos_cap,
              offsets if off_cap else None, off_cap, C.byref(meta))
    if code == -3:
        if meta.rows > 9 or meta.values > 9 * (n + 1) * 3 or meta.values % 3 != 0:
            raise NativePreviewError("native torus preview returned invalid size metadata")
        pos_cap, off_cap = meta.values, (meta.rows + 1 if meta.rows else 0)
        positions = array.array("d", bytes(pos_cap * 8)) if pos_cap else None
        offsets = (C.c_size_t * off_cap)() if off_cap else None
        code = fn(in_buf, 17, n, stage,
                  (C.c_double * pos_cap).from_buffer(positions) if pos_cap else None, pos_cap,
                  offsets if off_cap else None, off_cap, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native torus preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native torus preview protocol status {code}")
    if meta.rows > 9 or meta.values > pos_cap or meta.values % 3 != 0:
        raise NativePreviewError("native torus preview returned invalid output metadata")
    if meta.rows == 0:
        if meta.values != 0:
            raise NativePreviewError("native torus preview returned values with zero rows")
        _native_calls += 1
        return []
    if off_cap < meta.rows + 1 or offsets[0] != 0 or offsets[meta.rows] * 3 != meta.values:
        raise NativePreviewError("native torus preview returned invalid row offsets")
    if positions is None:
        raise NativePreviewError("native torus preview returned rows without position buffer")
    rows = []
    for r in range(meta.rows):
        s, e = offsets[r], offsets[r + 1]
        if s > e:
            raise NativePreviewError("native torus preview returned non-monotonic row offsets")
        rows.append(list(zip(positions[s * 3:e * 3:3], positions[s * 3 + 1:e * 3:3], positions[s * 3 + 2:e * 3:3])))
    _native_calls += 1
    return rows


class ConePacketMeta(C.Structure):
    _fields_ = [("positions_len", C.c_size_t), ("row_offsets_len", C.c_size_t),
                ("rows", C.c_size_t)]


_cone_cache = None


def _cone_binding():
    global _cone_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _cone_cache is not None and _cone_cache[0] == key:
        return _cone_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _cone_cache is not None and _cone_cache[0] == key:
            return _cone_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_cone_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t, C.c_size_t, C.c_uint32, C.c_uint32,
                C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(ConePacketMeta),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview cone library missing or stale: {path}: {exc}") from exc
        _cone_cache = key, fn
        return fn


def cone(center, cursor, plane, segments, *, stage=1, explicit_radius=None):
    global _native_calls
    fn = _cone_binding()
    try:
        n = operator.index(segments)
        st = operator.index(stage)
    except TypeError as exc:
        raise PreviewInputError("preview cone segments and stage must be integers") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    if not 0 <= st <= 2:
        raise PreviewInputError("preview cone stage must be in 0..2")
    flags = 1 if explicit_radius is not None else 0
    radius_val = _scalar(explicit_radius) if explicit_radius is not None else 0.0
    data = (_point(center) + _point(plane.xaxis) + _point(plane.yaxis)
            + _point(plane.zaxis) + _point(cursor) + (radius_val,))
    values = array.array("d", data)
    data_buf = (C.c_double * 16).from_buffer(values)
    meta = ConePacketMeta()
    code = fn(data_buf, 16, n, st, flags, None, 0, None, 0, C.byref(meta))
    if code == 0:
        if meta.rows != 0 or meta.positions_len != 0 or meta.row_offsets_len != 0:
            raise NativePreviewError("native preview returned invalid empty cone metadata")
        _native_calls += 1
        return []
    if code == -2:
        raise PreviewInputError("native preview cone refused nonfinite, malformed or excessive input")
    if code != -3:
        raise NativePreviewError(f"native preview cone protocol status {code}")
    if (not 1 <= meta.rows <= 5 or meta.row_offsets_len != meta.rows + 1
            or meta.positions_len == 0 or meta.positions_len % 3 != 0
            or meta.positions_len > (n + 9) * 3):
        raise NativePreviewError("native preview returned invalid cone packet metadata")
    positions = array.array("d", bytes(meta.positions_len * 8))
    if positions is None or len(positions) != meta.positions_len:
        raise NativePreviewError("failed to allocate cone preview positions buffer")
    pos_buf = (C.c_double * meta.positions_len).from_buffer(positions)
    off_buf = (C.c_size_t * meta.row_offsets_len)()
    meta2 = ConePacketMeta()
    code = fn(data_buf, 16, n, st, flags, pos_buf, meta.positions_len,
              off_buf, meta.row_offsets_len, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native preview cone refused nonfinite, malformed or excessive output")
    if code != 0:
        raise NativePreviewError(f"native preview cone protocol status {code}")
    if (meta2.rows != meta.rows or meta2.positions_len != meta.positions_len
            or meta2.row_offsets_len != meta.row_offsets_len):
        raise NativePreviewError("native preview cone pass-2 metadata mismatch")
    offsets = list(off_buf)
    total_points = meta2.positions_len // 3
    if (len(offsets) != meta2.rows + 1 or offsets[0] != 0 or offsets[-1] != total_points
            or any(offsets[i] > offsets[i + 1] for i in range(meta2.rows))):
        raise NativePreviewError("native preview cone returned non-monotonic row offsets")
    rows = []
    for i in range(meta2.rows):
        start = offsets[i] * 3
        stop = offsets[i + 1] * 3
        rows.append(list(zip(positions[start:stop:3], positions[start + 1:stop:3], positions[start + 2:stop:3])))
    _native_calls += 1
    return rows


class PacketMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_arraypolar_cache = None


def _arraypolar_binding():
    global _arraypolar_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _arraypolar_cache is not None and _arraypolar_cache[0] == key:
        return _arraypolar_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _arraypolar_cache is not None and _arraypolar_cache[0] == key:
            return _arraypolar_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_arraypolar_v1
            fn.argtypes = [
                C.POINTER(C.c_uint8), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(PacketMetadata),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required arraypolar preview library missing or stale: {path}: {exc}") from exc
        _arraypolar_cache = key, fn
        return fn


def arraypolar(args, cursor, plane, segments):
    """Display-only ArrayPolar angle-stage guide packet via required native C ABI."""
    global _native_calls
    fn = _arraypolar_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    arg_list = list(args or ())
    arg_count = len(arg_list)
    kinds = array.array(
        "B",
        (1 if (isinstance(a, (tuple, list)) and len(a) == 3
               and all(isinstance(c, (int, float)) for c in a))
         else 0 for a in arg_list),
    )
    center = _point(arg_list[1]) if arg_count > 1 and kinds[1] == 1 else (0.0, 0.0, 0.0)
    frame = array.array("d", center + _point(cursor) + _point(plane.xaxis) + _point(plane.yaxis))
    kinds_ptr = (C.c_uint8 * arg_count).from_buffer(kinds) if arg_count else None
    frame_ptr = (C.c_double * len(frame)).from_buffer(frame)

    meta1 = PacketMetadata()
    code = fn(kinds_ptr, arg_count, frame_ptr, len(frame), n,
              None, 0, None, 0, C.byref(meta1))
    if code == -2:
        raise PreviewInputError("native arraypolar preview refused nonfinite, malformed or excessive input/output")
    if code == 0:
        if meta1.rows != 0 or meta1.values != 0:
            raise NativePreviewError("native arraypolar preview returned inconsistent empty metadata")
        _native_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native arraypolar preview protocol status {code}")
    if meta1.rows == 0:
        if meta1.values != 0:
            raise NativePreviewError("native arraypolar preview returned nonzero values for zero rows")
        _native_calls += 1
        return []
    if meta1.values == 0 or meta1.values % 3 != 0 or meta1.values > (n + 3) * 3 or meta1.rows > 63:
        raise NativePreviewError("native arraypolar preview returned invalid size metadata")

    positions = array.array("d", bytes(meta1.values * 8))
    if positions is None:
        raise NativePreviewError("native arraypolar preview failed to allocate positions buffer")
    pos_buf = (C.c_double * meta1.values).from_buffer(positions)
    off_buf = (C.c_size_t * (meta1.rows + 1))()
    meta2 = PacketMetadata()
    code = fn(kinds_ptr, arg_count, frame_ptr, len(frame), n,
              pos_buf, meta1.values, off_buf, meta1.rows + 1, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native arraypolar preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native arraypolar preview protocol status {code}")
    if meta2.rows != meta1.rows or meta2.values != meta1.values:
        raise NativePreviewError("native arraypolar preview changed metadata between query and write")
    if meta2.rows == 0 and meta2.values != 0:
        raise NativePreviewError("native arraypolar preview returned nonzero values for zero rows")
    if off_buf[0] != 0 or off_buf[meta2.rows] * 3 != meta2.values:
        raise NativePreviewError("native arraypolar preview returned invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        start_pt, stop_pt = off_buf[i], off_buf[i + 1]
        if stop_pt < start_pt:
            raise NativePreviewError("native arraypolar preview returned non-monotonic row offsets")
        start, stop = start_pt * 3, stop_pt * 3
        rows.append(list(zip(positions[start:stop:3], positions[start + 1:stop:3], positions[start + 2:stop:3])))
    _native_calls += 1
    return rows


class RevolveMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_revolve_cache = None


def _revolve_binding():
    global _revolve_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _revolve_cache is not None and _revolve_cache[0] == key:
        return _revolve_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _revolve_cache is not None and _revolve_cache[0] == key:
            return _revolve_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_revolve_v1
            fn.argtypes = [C.c_uint32, C.c_uint32, C.POINTER(C.c_double), C.c_size_t,
                           C.c_size_t, C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t, C.POINTER(RevolveMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _revolve_cache = key, fn
        return fn


def revolve(points, cursor, frame=None, segments=64):
    """Display-only Revolve axis and angle-circle packet via required Rust ABI."""
    global _native_calls
    fn = _revolve_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    pts = list(points)
    if len(pts) == 0:
        stage, has_frame, data = 0, 0, ()
    elif len(pts) == 1:
        stage, has_frame, data = 1, 0, _point(pts[0]) + _point(cursor)
    elif len(pts) == 2:
        if frame is None:
            stage, has_frame, data = 2, 0, _point(pts[0]) + _point(pts[1]) + _point(cursor)
        else:
            try:
                frame_items = tuple(frame)
            except TypeError as exc:
                raise PreviewInputError("revolve preview frame must supply origin and axis") from exc
            if len(frame_items) not in (2, 3):
                raise PreviewInputError("revolve preview frame must supply origin and axis")
            stage, has_frame = 2, 1
            data = (_point(pts[0]) + _point(pts[1]) +
                    _point(frame_items[0]) + _point(frame_items[1]) + _point(cursor))
    else:
        raise PreviewInputError("revolve preview accepts at most two axis points")
    values = array.array("d", data)
    in_ptr = (C.c_double * len(values)).from_buffer(values) if values else None
    meta1 = RevolveMetadata()
    code1 = fn(stage, has_frame, in_ptr, len(values), n, None, 0, None, 0, C.byref(meta1))
    if code1 == -2:
        raise PreviewInputError("native revolve preview refused nonfinite, malformed or excessive input/output")
    if code1 == 0:
        if meta1.rows != 0 or meta1.values != 0:
            raise NativePreviewError("native revolve preview returned non-empty packet on zero-capacity query")
        _native_calls += 1
        return []
    if code1 != -3:
        raise NativePreviewError(f"native revolve preview protocol status {code1}")
    max_values = (n + 5) * 3
    if (meta1.rows == 0 or meta1.rows > 3 or meta1.values == 0 or
            meta1.values > max_values or meta1.values % 3 != 0):
        raise NativePreviewError("native revolve preview returned invalid output metadata")
    positions = array.array("d", bytes(meta1.values * 8))
    if positions is None:
        raise NativePreviewError("native revolve preview failed to allocate positions buffer")
    pos_buf = (C.c_double * meta1.values).from_buffer(positions)
    offsets = (C.c_size_t * (meta1.rows + 1))()
    meta2 = RevolveMetadata()
    code2 = fn(stage, has_frame, in_ptr, len(values), n,
               pos_buf, meta1.values, offsets, meta1.rows + 1, C.byref(meta2))
    if code2 == -2:
        raise PreviewInputError("native revolve preview refused nonfinite, malformed or excessive input/output")
    if code2 != 0:
        raise NativePreviewError(f"native revolve preview protocol status {code2}")
    if meta2.rows != meta1.rows or meta2.values != meta1.values:
        raise NativePreviewError("native revolve preview pass-2 metadata mismatch")
    off_list = [offsets[i] for i in range(meta2.rows + 1)]
    if (off_list[0] != 0 or off_list[-1] * 3 != meta2.values or
            any(off_list[i] > off_list[i + 1] for i in range(meta2.rows))):
        raise NativePreviewError("native revolve preview returned invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        start = off_list[i] * 3
        stop = off_list[i + 1] * 3
        rows.append(list(zip(positions[start:stop:3], positions[start + 1:stop:3], positions[start + 2:stop:3])))
    _native_calls += 1
    return rows


class Rotate3dMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_rotate3d_cache = None


def _rotate3d_binding():
    global _rotate3d_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _rotate3d_cache is not None and _rotate3d_cache[0] == key:
        return _rotate3d_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _rotate3d_cache is not None and _rotate3d_cache[0] == key:
            return _rotate3d_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_rotate3d_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_double),
                           C.c_size_t, C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t, C.POINTER(Rotate3dMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _rotate3d_cache = key, fn
        return fn


def rotate3d(points, cursor, segments):
    """Display-only Rotate3D reference preview via native two-pass ctypes ABI."""
    global _native_calls
    fn = _rotate3d_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    cur_tuple = _point(cursor)
    pts = [_point(p) for p in points[:3]]
    pick_flat = array.array("d", (c for p in pts for c in p))
    pick_ptr = (C.c_double * len(pick_flat)).from_buffer(pick_flat) if pick_flat else None
    cur_buf = array.array("d", cur_tuple)
    cur_ptr = (C.c_double * 3).from_buffer(cur_buf)
    meta = Rotate3dMetadata()
    code = fn(pick_ptr, len(pts), cur_ptr, n, None, 0, None, 0, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native rotate3d preview refused nonfinite, malformed or excessive input/output")
    if code not in (0, -3):
        raise NativePreviewError(f"native rotate3d preview protocol status {code}")
    max_values = (n + 5) * 3
    if (meta.rows > 3 or meta.values > max_values or meta.values % 3 != 0 or
            (meta.rows == 0 and meta.values != 0) or (meta.rows > 0 and meta.values == 0)):
        raise NativePreviewError("native rotate3d preview returned invalid output metadata")
    if meta.rows == 0:
        if code != 0:
            raise NativePreviewError("native rotate3d preview returned -3 for empty packet")
        _native_calls += 1
        return []
    output = array.array("d", bytes(meta.values * 8))
    offsets = (C.c_size_t * (meta.rows + 1))()
    meta2 = Rotate3dMetadata()
    code2 = fn(pick_ptr, len(pts), cur_ptr, n,
               (C.c_double * meta.values).from_buffer(output), meta.values,
               offsets, meta.rows + 1, C.byref(meta2))
    if code2 == -2:
        raise PreviewInputError("native rotate3d preview refused nonfinite, malformed or excessive input/output")
    if code2 != 0:
        raise NativePreviewError(f"native rotate3d preview protocol status {code2}")
    if meta2.rows != meta.rows or meta2.values != meta.values:
        raise NativePreviewError("native rotate3d preview pass-2 metadata mismatch")
    if offsets[0] != 0 or offsets[meta2.rows] * 3 != meta2.values:
        raise NativePreviewError("native rotate3d preview returned invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        start_pt, stop_pt = offsets[i], offsets[i + 1]
        if stop_pt < start_pt:
            raise NativePreviewError("native rotate3d preview returned non-monotonic row offsets")
        start, stop = start_pt * 3, stop_pt * 3
        rows.append(list(zip(output[start:stop:3], output[start + 1:stop:3], output[start + 2:stop:3])))
    _native_calls += 1
    return rows


class PacketMeta(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_CATENARY_MAX_ROWS = 1
_CATENARY_MAX_VALUES = 65 * 3
_catenary_cache = None
_catenary_native_calls = 0


def _catenary_binding():
    global _catenary_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _catenary_cache is not None and _catenary_cache[0] == key:
        return _catenary_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _catenary_cache is not None and _catenary_cache[0] == key:
            return _catenary_cache[1]
        try:
            lib = C.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], C.c_uint32
            if ver() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_catenary_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_double),
                           C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t, C.POINTER(PacketMeta)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _catenary_cache = key, fn
        return fn


def catenary(points, cursor):
    global _native_calls, _catenary_native_calls
    fn = _catenary_binding()
    pts = [_point(p) for p in points[:3]]
    cur = _point(cursor)
    pts_buf = (C.c_double * (len(pts) * 3))(*(c for p in pts for c in p)) if pts else None
    cur_buf = (C.c_double * 3)(*cur)
    meta1 = PacketMeta()
    code = fn(pts_buf, len(pts), cur_buf, None, 0, None, 0, C.byref(meta1))
    if code == -2:
        raise PreviewInputError("native catenary preview refused nonfinite or malformed input")
    if code not in (0, -3):
        raise NativePreviewError(f"native catenary preview status {code}")
    if (meta1.rows > _CATENARY_MAX_ROWS or meta1.values > _CATENARY_MAX_VALUES or
            (meta1.rows == 0) != (meta1.values == 0) or meta1.values % 3 != 0):
        raise NativePreviewError("native catenary preview invalid size metadata")
    if meta1.rows == 0:
        if code != 0:
            raise NativePreviewError(f"native catenary preview status {code}")
        _native_calls += 1
        _catenary_native_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native catenary preview unexpected status {code}")
    pos = array.array("d", bytes(meta1.values * 8))
    off = (C.c_size_t * (meta1.rows + 1))()
    meta2 = PacketMeta()
    code = fn(pts_buf, len(pts), cur_buf, (C.c_double * meta1.values).from_buffer(pos),
              meta1.values, off, meta1.rows + 1, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native catenary preview refused nonfinite or malformed input")
    if code != 0 or meta2.values != meta1.values or meta2.rows != meta1.rows:
        raise NativePreviewError(f"native catenary preview pass-2 failure ({code})")
    if off[0] != 0 or off[meta2.rows] * 3 != meta2.values:
        raise NativePreviewError("native catenary preview invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        a, b = off[i], off[i + 1]
        if b < a:
            raise NativePreviewError("native catenary preview non-monotonic row offsets")
        rows.append(list(zip(pos[a * 3:b * 3:3], pos[a * 3 + 1:b * 3:3], pos[a * 3 + 2:b * 3:3])))
    _native_calls += 1
    _catenary_native_calls += 1
    return rows


_MAX_POLYHEDRON_VERTICES = 1_000_000
_MAX_POLYHEDRON_LOOPS = 1_000_000
_MAX_POLYHEDRON_INDICES = 4_000_000
_polyhedron_winding_cache = None
_polyhedron_winding_calls = 0


def _polyhedron_winding_binding():
    global _polyhedron_winding_cache
    raw_env = os.environ.get("NARWHAL_PURE_CORE")
    if raw_env == "":
        raise NativePreviewError(
            "NARWHAL_PURE_CORE is set to an empty string; refusing packaged fallback"
        )
    key = raw_env or "<packaged>"
    if _polyhedron_winding_cache is not None and _polyhedron_winding_cache[0] == key:
        return _polyhedron_winding_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _polyhedron_winding_cache is not None and _polyhedron_winding_cache[0] == key:
            return _polyhedron_winding_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required polyhedron winding ABI version mismatch")
            fn = lib.narwhal_pure_core_polyhedron_signed_volume_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_uint32), C.c_size_t,
                C.POINTER(C.c_uint32), C.c_size_t,
                C.POINTER(C.c_double),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(
                f"required polyhedron winding library missing or stale: {path}: {exc}"
            ) from exc
        _polyhedron_winding_cache = (key, fn, lib)
        return fn


def _u32_buffer(values):
    if not values:
        return None
    if values.itemsize == C.sizeof(C.c_uint32):
        return (C.c_uint32 * len(values)).from_buffer(values)
    return (C.c_uint32 * len(values))(*values)


def polyhedron_signed_volume(verts, faces):
    """Required Rust signed volume for exact all-planar polyhedron face loops."""
    global _polyhedron_winding_calls
    fn = _polyhedron_winding_binding()
    flat_verts = array.array("d")
    vertex_count = 0
    for pt in verts:
        vertex_count += 1
        if vertex_count > _MAX_POLYHEDRON_VERTICES:
            raise PreviewInputError("polyhedron vertex count exceeds native bound")
        flat_verts.extend(_point(pt))
    indices = array.array("I")
    lengths = array.array("I")
    for loops in faces:
        for loop in loops:
            if len(lengths) >= _MAX_POLYHEDRON_LOOPS:
                raise PreviewInputError("polyhedron loop count exceeds native bound")
            start = len(indices)
            for raw_idx in loop:
                if isinstance(raw_idx, bool):
                    raise PreviewInputError("polyhedron vertex index must be an integer")
                try:
                    idx = operator.index(raw_idx)
                except TypeError as exc:
                    raise PreviewInputError("polyhedron vertex index must be an integer") from exc
                if idx < 0 or idx > 0xFFFFFFFF:
                    raise PreviewInputError("polyhedron 1-based vertex index out of range")
                if len(indices) >= _MAX_POLYHEDRON_INDICES:
                    raise PreviewInputError("polyhedron index count exceeds native bound")
                indices.append(idx)
            lengths.append(len(indices) - start)
    v_buf = (C.c_double * len(flat_verts)).from_buffer(flat_verts) if flat_verts else None
    i_buf = _u32_buffer(indices)
    l_buf = _u32_buffer(lengths)
    out = C.c_double(math.nan)
    code = fn(v_buf, vertex_count, i_buf, len(indices), l_buf, len(lengths), C.byref(out))
    if code == -2:
        raise PreviewInputError(
            "native polyhedron signed volume refused malformed, out-of-range, nonfinite, or excessive input"
        )
    if code != 0:
        raise NativePreviewError(f"native polyhedron signed volume protocol status {code}")
    volume = float(out.value)
    if not math.isfinite(volume):
        raise NativePreviewError("native polyhedron signed volume returned nonfinite value")
    _polyhedron_winding_calls += 1
    return volume


_affine_cache = None
_affine_native_calls = 0
_F64P = C.POINTER(C.c_double)


def _affine_bindings():
    global _affine_cache
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    if explicit == "":
        raise NativePreviewError("NARWHAL_PURE_CORE is empty; refusing packaged fallback")
    key = explicit if explicit is not None else "<packaged>"
    if _affine_cache is not None and _affine_cache[0] == key:
        return _affine_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _affine_cache is not None and _affine_cache[0] == key:
            return _affine_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required affine coordination ABI version mismatch")
            inv_fn = lib.narwhal_pure_core_affine_invert_v1
            inv_fn.argtypes, inv_fn.restype = [_F64P, _F64P], C.c_int32
            mul_fn = lib.narwhal_pure_core_affine_compose_v1
            mul_fn.argtypes, mul_fn.restype = [_F64P, _F64P, _F64P], C.c_int32
            sim_fn = lib.narwhal_pure_core_affine_is_similarity_v1
            sim_fn.argtypes, sim_fn.restype = [_F64P, C.POINTER(C.c_uint8)], C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required affine coordination library missing or stale: {path}: {exc}") from exc
        fns = (inv_fn, mul_fn, sim_fn)
        _affine_cache = (key, fns, lib)
        return fns


def _mat16(matrix):
    try:
        vals = tuple(float(v) for v in matrix)
    except (TypeError, ValueError, OverflowError) as exc:
        raise PreviewInputError("affine matrix must contain 16 real entries") from exc
    if len(vals) != 16:
        raise PreviewInputError("affine matrix must contain exactly 16 entries")
    return (C.c_double * 16)(*vals)


def _unpack_mat16(buf, label):
    vals = [float(buf[i]) for i in range(16)]
    if not all(math.isfinite(v) for v in vals):
        raise NativePreviewError(f"native {label} returned nonfinite entries")
    return vals


def invert_affine16(matrix):
    global _native_calls, _affine_native_calls
    inv_fn, _, _ = _affine_bindings()
    buf = _mat16(matrix)
    out = (C.c_double * 16)()
    code = inv_fn(buf, out)
    if code == 1:
        _native_calls += 1
        _affine_native_calls += 1
        return None
    if code == -2:
        raise PreviewInputError("native affine inverse refused nonfinite or non-affine matrix")
    if code != 0:
        raise NativePreviewError(f"native affine inverse protocol status {code}")
    result = _unpack_mat16(out, "affine inverse")
    _native_calls += 1
    _affine_native_calls += 1
    return result


def compose_affine16(lhs, rhs):
    global _native_calls, _affine_native_calls
    _, mul_fn, _ = _affine_bindings()
    a_buf, b_buf = _mat16(lhs), _mat16(rhs)
    out = (C.c_double * 16)()
    code = mul_fn(a_buf, b_buf, out)
    if code == -2:
        raise PreviewInputError("native affine composition refused nonfinite or non-affine matrix")
    if code != 0:
        raise NativePreviewError(f"native affine composition protocol status {code}")
    result = _unpack_mat16(out, "affine composition")
    _native_calls += 1
    _affine_native_calls += 1
    return result


def is_similarity_affine16(matrix):
    global _native_calls, _affine_native_calls
    _, _, sim_fn = _affine_bindings()
    buf = _mat16(matrix)
    flag = C.c_uint8(0)
    code = sim_fn(buf, C.byref(flag))
    if code == -2:
        raise PreviewInputError("native affine similarity refused nonfinite or non-affine matrix")
    if code != 0:
        raise NativePreviewError(f"native affine similarity protocol status {code}")
    if flag.value not in (0, 1):
        raise NativePreviewError(f"native affine similarity returned invalid flag {flag.value}")
    _native_calls += 1
    _affine_native_calls += 1
    return bool(flag.value)


class ExtrudeCrvMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


MAX_EXTRUDECRV_ROWS = 100_000
MAX_EXTRUDECRV_VALUES = 3_000_000
_extrudecrv_cache = None
_extrudecrv_calls = 0


def _extrudecrv_binding():
    global _extrudecrv_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _extrudecrv_cache is not None and _extrudecrv_cache[0] == key:
        return _extrudecrv_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _extrudecrv_cache is not None and _extrudecrv_cache[0] == key:
            return _extrudecrv_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_extrudecrv_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.c_uint32,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(ExtrudeCrvMetadata),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required extrudecrv preview library missing or stale: {path}: {exc}") from exc
        _extrudecrv_cache = key, fn
        return fn


def extrudecrv(profiles, origin, direction, cursor, *, both_sides=False, dir_pick=None, dir_base=None):
    """Required native untapered multi-profile ExtrudeCrv preview packet (display only)."""
    global _native_calls, _extrudecrv_calls
    fn = _extrudecrv_binding()
    flat = array.array("d")
    offsets = [0] if profiles else []
    count = 0
    for profile in profiles:
        for pt in profile:
            flat.extend(_point(pt))
            count += 1
        offsets.append(count)
    flags = 1 if both_sides else 0
    if dir_pick == "band":
        params = array.array("d", _point(dir_base) + (0.0, 0.0, 0.0) + _point(cursor))
        flags |= 4
    elif dir_pick == "only":
        params = array.array("d", (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0))
        flags |= 2
    elif dir_pick is None:
        params = array.array("d", _point(origin) + _point(direction) + _point(cursor))
    else:
        raise PreviewInputError(f"unsupported extrudecrv dir_pick mode: {dir_pick!r}")

    coords_arg = (C.c_double * len(flat)).from_buffer(flat) if flat else None
    offsets_arg = (C.c_size_t * len(offsets))(*offsets) if offsets else None
    params_arg = (C.c_double * 9).from_buffer(params)

    meta = ExtrudeCrvMetadata()
    code = fn(coords_arg, len(flat), offsets_arg, len(offsets), params_arg, 9, flags,
              None, 0, None, 0, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native extrudecrv preview refused nonfinite, malformed or excessive input/output")
    if code == 0:
        if meta.rows != 0 or meta.values != 0:
            raise NativePreviewError("native extrudecrv preview returned nonzero metadata for zero capacity")
        _native_calls += 1
        _extrudecrv_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native extrudecrv preview protocol status {code}")
    if (meta.rows == 0 or meta.values == 0 or meta.values % 3 != 0 or
            meta.rows > MAX_EXTRUDECRV_ROWS or meta.values > MAX_EXTRUDECRV_VALUES):
        raise NativePreviewError("native extrudecrv preview returned invalid or excessive output metadata")

    out_coords = array.array("d", bytes(meta.values * 8))
    out_offsets = (C.c_size_t * (meta.rows + 1))()
    meta2 = ExtrudeCrvMetadata()
    code = fn(coords_arg, len(flat), offsets_arg, len(offsets), params_arg, 9, flags,
              (C.c_double * meta.values).from_buffer(out_coords), meta.values,
              out_offsets, meta.rows + 1, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native extrudecrv preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native extrudecrv preview protocol status {code}")
    if meta2.values != meta.values or meta2.rows != meta.rows:
        raise NativePreviewError("native extrudecrv preview metadata mismatch between passes")
    if (meta2.rows == 0 and meta2.values != 0) or (meta2.rows > 0 and (
            out_offsets[0] != 0 or out_offsets[meta2.rows] * 3 != meta2.values)):
        raise NativePreviewError("native extrudecrv preview returned invalid row offsets")

    rows = []
    for i in range(meta2.rows):
        start_pt = out_offsets[i]
        stop_pt = out_offsets[i + 1]
        if stop_pt < start_pt:
            raise NativePreviewError("native extrudecrv preview returned non-monotonic row offsets")
        start = start_pt * 3
        stop = stop_pt * 3
        rows.append(list(zip(out_coords[start:stop:3], out_coords[start + 1:stop:3], out_coords[start + 2:stop:3])))
    _native_calls += 1
    _extrudecrv_calls += 1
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


_TRIM_LOOP_MAX_TRIMS = 1 << 20
_TRIM_LOOP_MAX_POINTS = 1 << 20
_trim_loop_cache = None
_trim_loop_calls = 0


def _trim_loop_binding():
    global _trim_loop_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _trim_loop_cache is not None and _trim_loop_cache[0] == key:
        return _trim_loop_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _trim_loop_cache is not None and _trim_loop_cache[0] == key:
            return _trim_loop_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_trim_loop_stitch_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.POINTER(C.c_uint8), C.c_size_t,
                C.c_double,
                C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_size_t),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _trim_loop_cache = key, fn
        return fn


def stitch_trim_loop_3d(edges, tol=1e-7):
    """Display-only oriented edge-sample stitching for trimmed planar face loops."""
    global _trim_loop_calls
    fn = _trim_loop_binding()
    tol_f = _scalar(tol)
    flat = array.array("d")
    counts = []
    rev_flags = bytearray()
    total_points = 0
    for edge_entry in edges:
        if len(counts) >= _TRIM_LOOP_MAX_TRIMS:
            raise PreviewInputError("trim loop exceeds maximum trim count")
        try:
            pts_seq, is_reversed = edge_entry
        except (TypeError, ValueError) as exc:
            raise PreviewInputError("trim edge entry must be (points, is_reversed)") from exc
        edge_count = 0
        for p in pts_seq:
            if total_points >= _TRIM_LOOP_MAX_POINTS:
                raise PreviewInputError("trim loop exceeds maximum point count")
            flat.extend(_point(p))
            edge_count += 1
            total_points += 1
        counts.append(edge_count)
        rev_flags.append(1 if bool(is_reversed) else 0)

    trim_count = len(counts)
    pts_ptr = (C.c_double * len(flat)).from_buffer(flat) if total_points else None
    counts_ptr = (C.c_size_t * trim_count)(*counts) if trim_count else None
    rev_ptr = (C.c_uint8 * trim_count).from_buffer(rev_flags) if trim_count else None

    out_count = C.c_size_t(0)
    code = fn(pts_ptr, total_points, counts_ptr, rev_ptr, trim_count, tol_f,
              None, 0, C.byref(out_count))
    if code == -2:
        raise PreviewInputError("native trim loop refused nonfinite, malformed or excessive input")
    if code == 0:
        if out_count.value != 0:
            raise NativePreviewError("native trim loop returned non-zero count for zero capacity")
        _trim_loop_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native trim loop protocol status {code}")

    needed = out_count.value
    if needed == 0 or needed > total_points or needed > _TRIM_LOOP_MAX_POINTS:
        raise NativePreviewError("native trim loop returned invalid output count")

    output = array.array("d", bytes(needed * 3 * 8))
    written = C.c_size_t(0)
    code = fn(pts_ptr, total_points, counts_ptr, rev_ptr, trim_count, tol_f,
              (C.c_double * (needed * 3)).from_buffer(output), needed, C.byref(written))
    if code == -2:
        raise PreviewInputError("native trim loop refused nonfinite, malformed or excessive input")
    if code != 0 or written.value != needed:
        raise NativePreviewError(f"native trim loop protocol status {code}")
    _trim_loop_calls += 1
    return list(zip(output[0::3], output[1::3], output[2::3]))


class SphereMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t),
                ("row_offsets_len", C.c_size_t)]


_sphere_cache = None


def _sphere_binding():
    global _sphere_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _sphere_cache is not None and _sphere_cache[0] == key:
        return _sphere_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _sphere_cache is not None and _sphere_cache[0] == key:
            return _sphere_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_sphere_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.c_size_t, C.c_uint32,
                           C.POINTER(C.c_double), C.c_size_t,
                           C.POINTER(C.c_size_t), C.c_size_t, C.POINTER(SphereMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required sphere preview library missing or stale: {path}: {exc}") from exc
        _sphere_cache = key, fn
        return fn


def sphere(center, cursor, plane, has_explicit_radius, explicit_radius, segments):
    global _native_calls
    fn = _sphere_binding()
    try:
        n = operator.index(segments)
    except TypeError as exc:
        raise PreviewInputError("preview segments must be an integer") from exc
    if not 1 <= n <= 100000:
        raise PreviewInputError("preview segments must be in 1..100000")
    cur = (0.0, 0.0, 0.0) if (has_explicit_radius and cursor is None) else _point(cursor)
    rad = _scalar(explicit_radius) if has_explicit_radius else 0.0
    data = (_point(center) + cur + _point(plane.xaxis) +
            _point(plane.yaxis) + _point(plane.zaxis) + (rad,))
    values = array.array("d", data)
    data_buf = (C.c_double * len(values)).from_buffer(values)
    mode = 1 if has_explicit_radius else 0
    meta1 = SphereMetadata()
    code = fn(data_buf, len(values), n, mode, None, 0, None, 0, C.byref(meta1))
    if code == -2:
        raise PreviewInputError("native sphere preview refused nonfinite, malformed or excessive input/output")
    if code != -3:
        raise NativePreviewError(f"native sphere preview size query status {code}")
    max_values = 7 * (n + 1) * 3
    if (meta1.rows > 7 or meta1.row_offsets_len != meta1.rows + 1 or
            meta1.values > max_values or meta1.values % 3 != 0):
        raise NativePreviewError("native sphere preview returned invalid size metadata")
    if meta1.rows == 0:
        if meta1.values != 0:
            raise NativePreviewError("native sphere preview returned nonzero values for empty rows")
        _native_calls += 1
        return []
    positions = array.array("d", bytes(meta1.values * 8))
    if positions is None or len(positions) != meta1.values:
        raise NativePreviewError("native sphere preview positions buffer allocation failed")
    row_offsets = (C.c_size_t * meta1.row_offsets_len)()
    meta2 = SphereMetadata()
    code = fn(data_buf, len(values), n, mode,
              (C.c_double * meta1.values).from_buffer(positions), meta1.values,
              row_offsets, meta1.row_offsets_len, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native sphere preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native sphere preview protocol status {code}")
    if (meta2.values, meta2.rows, meta2.row_offsets_len) != (meta1.values, meta1.rows, meta1.row_offsets_len):
        raise NativePreviewError("native sphere preview metadata mismatch between passes")
    offsets = list(row_offsets)
    if (len(offsets) != meta2.rows + 1 or offsets[0] != 0 or
            offsets[-1] * 3 != meta2.values or
            any(offsets[i] > offsets[i + 1] for i in range(meta2.rows))):
        raise NativePreviewError("native sphere preview returned invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        start, stop = offsets[i] * 3, offsets[i + 1] * 3
        rows.append(list(zip(positions[start:stop:3], positions[start + 1:stop:3], positions[start + 2:stop:3])))
    _native_calls += 1
    return rows


class AngleMetadata(C.Structure):
    _fields_ = [("values", C.c_size_t), ("rows", C.c_size_t)]


_angle_cache = None


def _angle_binding():
    global _angle_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _angle_cache is not None and _angle_cache[0] == key:
        return _angle_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _angle_cache is not None and _angle_cache[0] == key:
            return _angle_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_angle_v1
            fn.argtypes = [C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_double),
                           C.POINTER(C.c_double), C.c_size_t, C.POINTER(C.c_size_t),
                           C.c_size_t, C.POINTER(AngleMetadata)]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required angle preview library missing or stale: {path}: {exc}") from exc
        _angle_cache = key, fn
        return fn


def angle(points, cursor):
    global _native_calls
    fn = _angle_binding()
    pts = [_point(p) for p in points]
    cur = array.array("d", _point(cursor))
    flat = array.array("d", (c for p in pts for c in p))
    pts_ptr = (C.c_double * len(flat)).from_buffer(flat) if flat else None
    cur_ptr = (C.c_double * 3).from_buffer(cur)
    meta = AngleMetadata()
    code = fn(pts_ptr, len(pts), cur_ptr, None, 0, None, 0, C.byref(meta))
    if code == -2:
        raise PreviewInputError("native angle preview refused nonfinite, malformed or excessive input")
    if code == 0:
        if meta.rows != 0 or meta.values != 0:
            raise NativePreviewError("native angle preview returned nonzero metadata for empty stage")
        _native_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native angle preview protocol status {code}")
    if meta.rows == 0 or meta.rows > 2 or meta.values == 0 or meta.values > 12 or meta.values % 3 != 0:
        raise NativePreviewError("native angle preview returned invalid size metadata")
    positions = array.array("d", bytes(meta.values * 8))
    pos_buf = (C.c_double * meta.values).from_buffer(positions)
    if pos_buf is None:
        raise NativePreviewError("native angle preview positions buffer is unavailable")
    row_offsets = (C.c_size_t * (meta.rows + 1))()
    meta2 = AngleMetadata()
    code = fn(pts_ptr, len(pts), cur_ptr, pos_buf, meta.values, row_offsets, meta.rows + 1, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native angle preview refused nonfinite, malformed or excessive input")
    if code != 0:
        raise NativePreviewError(f"native angle preview protocol status {code}")
    if meta2.rows != meta.rows or meta2.values != meta.values:
        raise NativePreviewError("native angle preview pass-2 metadata mismatch")
    if meta2.rows == 0:
        if meta2.values != 0:
            raise NativePreviewError("native angle preview returned nonzero values for zero rows")
        _native_calls += 1
        return []
    total_points = meta2.values // 3
    offsets = [row_offsets[i] for i in range(meta2.rows + 1)]
    if offsets[0] != 0 or offsets[-1] != total_points or any(offsets[i] > offsets[i + 1] for i in range(meta2.rows)):
        raise NativePreviewError("native angle preview returned invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        start, stop = offsets[i] * 3, offsets[i + 1] * 3
        rows.append(list(zip(positions[start:stop:3], positions[start + 1:stop:3], positions[start + 2:stop:3])))
    _native_calls += 1
    return rows


_picture_cache = None
_MAX_PICTURE_POINTS = 1024
_MAX_PICTURE_ROWS = 1
_MAX_PICTURE_VALUES = 15


def _picture_binding():
    global _picture_cache
    key = os.environ.get("NARWHAL_PURE_CORE") or "<packaged>"
    if _picture_cache is not None and _picture_cache[0] == key:
        return _picture_cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
            "libnarwhal_pure_core.so")
    path = Path(key).expanduser() if key != "<packaged>" else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _picture_cache is not None and _picture_cache[0] == key:
            return _picture_cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativePreviewError("required preview ABI version mismatch")
            fn = lib.narwhal_pure_core_preview_picture_v1
            fn.argtypes = [
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_double), C.c_size_t,
                C.POINTER(C.c_size_t), C.c_size_t,
                C.POINTER(PacketMetadata),
            ]
            fn.restype = C.c_int32
        except (OSError, AttributeError) as exc:
            raise NativePreviewError(f"required preview library missing or stale: {path}: {exc}") from exc
        _picture_cache = key, fn
        return fn


def picture_defining_corners(points, cursor, plane):
    global _native_calls
    fn = _picture_binding()
    try:
        frame_vals = _point(plane.origin) + _point(plane.xaxis) + _point(plane.yaxis) + _point(plane.zaxis)
    except AttributeError as exc:
        raise PreviewInputError("preview plane must expose origin, xaxis, yaxis, zaxis") from exc
    cursor_vals = _point(cursor)
    pts_list = list(points)
    if len(pts_list) > _MAX_PICTURE_POINTS:
        raise PreviewInputError("preview picture point count exceeds bound")
    flat_pts = []
    for pt in pts_list:
        flat_pts.extend(_point(pt))
    frame_arr = array.array("d", frame_vals)
    cursor_arr = array.array("d", cursor_vals)
    pts_arr = array.array("d", flat_pts)
    frame_ptr = (C.c_double * len(frame_arr)).from_buffer(frame_arr)
    cursor_ptr = (C.c_double * len(cursor_arr)).from_buffer(cursor_arr)
    pts_ptr = (C.c_double * len(pts_arr)).from_buffer(pts_arr) if pts_arr else None
    meta1 = PacketMetadata()
    code = fn(frame_ptr, len(frame_arr), pts_ptr, len(pts_list),
              cursor_ptr, len(cursor_arr), None, 0, None, 0, C.byref(meta1))
    if code == -2:
        raise PreviewInputError("native preview refused nonfinite, malformed or excessive input/output")
    if code == 0:
        if meta1.rows != 0 or meta1.values != 0:
            raise NativePreviewError("native picture preview returned non-empty metadata on zero-capacity query")
        _native_calls += 1
        return []
    if code != -3:
        raise NativePreviewError(f"native picture preview protocol status {code}")
    if (meta1.rows > _MAX_PICTURE_ROWS or meta1.values > _MAX_PICTURE_VALUES or
            meta1.values % 3 != 0 or (meta1.rows == 0 and meta1.values != 0)):
        raise NativePreviewError("native picture preview returned invalid size-query metadata")
    if meta1.rows == 0:
        _native_calls += 1
        return []
    positions = array.array("d", bytes(meta1.values * 8))
    if positions is None:
        raise NativePreviewError("native picture preview failed to allocate positions buffer")
    offsets = (C.c_size_t * (meta1.rows + 1))()
    pos_ptr = (C.c_double * meta1.values).from_buffer(positions) if meta1.values else None
    meta2 = PacketMetadata()
    code = fn(frame_ptr, len(frame_arr), pts_ptr, len(pts_list),
              cursor_ptr, len(cursor_arr), pos_ptr, meta1.values,
              offsets, meta1.rows + 1, C.byref(meta2))
    if code == -2:
        raise PreviewInputError("native preview refused nonfinite, malformed or excessive input/output")
    if code != 0:
        raise NativePreviewError(f"native picture preview protocol status {code}")
    if (meta2.values != meta1.values or meta2.rows != meta1.rows or
            (meta2.rows == 0 and meta2.values != 0)):
        raise NativePreviewError("native picture preview returned mismatched pass-2 metadata")
    if offsets[0] != 0 or offsets[meta2.rows] * 3 != meta2.values:
        raise NativePreviewError("native picture preview returned invalid row offsets")
    rows = []
    for i in range(meta2.rows):
        if offsets[i + 1] < offsets[i]:
            raise NativePreviewError("native picture preview returned non-monotonic row offsets")
        start = offsets[i] * 3
        stop = offsets[i + 1] * 3
        rows.append(list(zip(
            positions[start:stop:3],
            positions[start + 1:stop:3],
            positions[start + 2:stop:3],
        )))
    _native_calls += 1
    return rows
