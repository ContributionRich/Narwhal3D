"""Required Rust-backed geometry adapter for curve ``Offset`` corners, caps,
``Loose`` control-point offsets, and ``Trim`` control.

Python owns only extracting coordinates from ``rhino3dm`` curves, marshalling
via ``ctypes`` to ``narwhal_pure_core``, validating the native reply, and
constructing exact ``rhino3dm`` primitives. No Python geometry fallback exists.
"""
from __future__ import annotations

import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_VERTS = 1_048_576

_OK = 0
_ERR_SHORT = 1

_CORNER_CODES = {
    "sharp": 0,
    "chamfer": 1,
    "round": 2,
    "smooth": 3,
}

_CAP_CODES = {
    "flat": 1,
    "round": 2,
}

_SEG_LINE = 0
_SEG_ARC = 1
_SEG_SMOOTH_BEZIER = 2

_F64P = ctypes.POINTER(ctypes.c_double)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeOffsetCornersError(RuntimeError):
    """Required native Offset corners/options support is missing, stale, or invalid."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeOffsetCornersError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _binding():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (Path(signature[1]).expanduser() if signature[0] == "env"
            else Path(__file__).resolve().parent / "native" / _library_name())
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if int(version()) != _ABI_VERSION:
                raise NativeOffsetCornersError(
                    f"Offset corners native ABI mismatch: {path}"
                )

            fn_poly = lib.narwhal_pure_core_offset_polyline_v1
            fn_poly.argtypes = [
                _F64P, ctypes.c_size_t,
                _F64P, ctypes.c_double,
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                _U32P, ctypes.c_size_t, _SIZEP,
                _F64P, ctypes.c_size_t, _SIZEP,
            ]
            fn_poly.restype = ctypes.c_int32

            fn_cap = lib.narwhal_pure_core_offset_cap_v1
            fn_cap.argtypes = [
                _F64P, _F64P, _F64P, ctypes.c_uint32,
                _U32P, _F64P, ctypes.c_size_t, _SIZEP,
            ]
            fn_cap.restype = ctypes.c_int32

            fn_loose_poly = lib.narwhal_pure_core_offset_loose_polyline_v1
            fn_loose_poly.argtypes = [
                _F64P, ctypes.c_size_t,
                _F64P, ctypes.c_double, ctypes.c_uint32,
                _F64P, ctypes.c_size_t, _SIZEP,
            ]
            fn_loose_poly.restype = ctypes.c_int32

            fn_loose = lib.narwhal_pure_core_offset_loose_points_v1
            fn_loose.argtypes = [
                _F64P, _F64P, ctypes.c_size_t,
                _F64P, ctypes.c_double, ctypes.c_uint32,
                _F64P, ctypes.c_size_t, _SIZEP,
            ]
            fn_loose.restype = ctypes.c_int32

            fn_polycurve = lib.narwhal_pure_core_offset_polycurve_v1
            fn_polycurve.argtypes = [
                _U32P, ctypes.c_size_t,
                _F64P, ctypes.c_size_t,
                _F64P, ctypes.c_double,
                ctypes.c_uint32, ctypes.c_uint32, ctypes.c_uint32,
                _U32P, ctypes.c_size_t, _SIZEP,
                _F64P, ctypes.c_size_t, _SIZEP,
            ]
            fn_polycurve.restype = ctypes.c_int32

            fn_loose_nurbs = lib.narwhal_pure_core_offset_loose_nurbs_v1
            fn_loose_nurbs.argtypes = [
                _F64P, ctypes.c_size_t,
                _F64P, ctypes.c_size_t,
                ctypes.c_uint32, ctypes.c_uint32,
                _F64P, ctypes.c_double,
                _F64P, ctypes.c_size_t, _SIZEP,
            ]
            fn_loose_nurbs.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeOffsetCornersError(
                f"required Offset corners native library missing or stale: {path}: {exc}"
            ) from exc
        fns = (fn_poly, fn_cap, fn_loose, fn_loose_poly, fn_polycurve, fn_loose_nurbs)
        _cache = (signature, fns, lib)
        return fns


def available():
    """Return True when the required native Offset corners ABI is loaded."""
    _binding()
    return True


def _pack_points(points):
    pts = list(points)
    if not 2 <= len(pts) <= _MAX_VERTS:
        raise ValueError(f"point count out of bounds: {len(pts)}")
    flat = []
    for pt in pts:
        if len(pt) != 3:
            raise ValueError("every point must have 3 coordinates")
        x, y, z = float(pt[0]), float(pt[1]), float(pt[2])
        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
            raise ValueError("non-finite point coordinate")
        flat.extend((x, y, z))
    return len(pts), (ctypes.c_double * len(flat))(*flat)


def _pack_vec3(vec, label):
    if len(vec) != 3:
        raise ValueError(f"{label} must have 3 coordinates")
    x, y, z = float(vec[0]), float(vec[1]), float(vec[2])
    if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
        raise ValueError(f"non-finite {label}")
    return (ctypes.c_double * 3)(x, y, z)


def _unpack_segments(kinds, pts, seg_count, double_count):
    out = []
    offset = 0
    for i in range(seg_count):
        kind = int(kinds[i])
        if kind == _SEG_LINE:
            need = 6
        elif kind == _SEG_ARC:
            need = 9
        elif kind == _SEG_SMOOTH_BEZIER:
            need = 12
        else:
            raise NativeOffsetCornersError(f"unknown segment kind from native core: {kind}")
        if offset + need > double_count:
            raise NativeOffsetCornersError("truncated segment payload from native core")
        vals = [float(pts[offset + k]) for k in range(need)]
        if not all(math.isfinite(v) for v in vals):
            raise NativeOffsetCornersError("non-finite coordinate returned from native core")
        offset += need
        if kind == _SEG_LINE:
            out.append(("line", (vals[0], vals[1], vals[2]), (vals[3], vals[4], vals[5])))
        elif kind == _SEG_ARC:
            out.append((
                "arc",
                (vals[0], vals[1], vals[2]),
                (vals[3], vals[4], vals[5]),
                (vals[6], vals[7], vals[8]),
            ))
        else:
            cps = tuple((vals[k * 3], vals[k * 3 + 1], vals[k * 3 + 2]) for k in range(4))
            out.append(("smooth_bezier", cps))
    if offset != double_count:
        raise NativeOffsetCornersError("trailing coordinate data returned from native core")
    return out


def offset_polyline(verts, normal, distance, corner="Sharp", trim=True, closed=False):
    """Return exact offset segment specs for a planar polyline from Rust."""
    global _native_calls
    style = _CORNER_CODES.get(str(corner).lower())
    if style is None:
        raise ValueError(f"unsupported corner style: {corner!r}")
    dist = float(distance)
    if not math.isfinite(dist) or abs(dist) <= 1e-15:
        raise ValueError("offset distance must be finite and non-zero")
    vert_count, vert_buf = _pack_points(verts)
    norm_buf = _pack_vec3(normal, "normal")
    fn_poly = _binding()[0]

    out_segs = ctypes.c_size_t(0)
    out_doubles = ctypes.c_size_t(0)
    rc = fn_poly(
        vert_buf, vert_count, norm_buf, dist,
        style, 1 if trim else 0, 1 if closed else 0,
        None, 0, ctypes.byref(out_segs),
        None, 0, ctypes.byref(out_doubles),
    )
    if rc != _ERR_SHORT:
        raise ValueError(f"native polyline offset rejected input (status {rc})")

    need_segs = int(out_segs.value)
    need_doubles = int(out_doubles.value)
    if need_segs == 0 or need_doubles == 0:
        raise NativeOffsetCornersError("native polyline offset returned empty sizing")

    kinds_buf = (ctypes.c_uint32 * need_segs)()
    pts_buf = (ctypes.c_double * need_doubles)()
    rc = fn_poly(
        vert_buf, vert_count, norm_buf, dist,
        style, 1 if trim else 0, 1 if closed else 0,
        kinds_buf, need_segs, ctypes.byref(out_segs),
        pts_buf, need_doubles, ctypes.byref(out_doubles),
    )
    if rc != _OK:
        raise NativeOffsetCornersError(f"native polyline offset failed on fill pass ({rc})")
    result = _unpack_segments(kinds_buf, pts_buf, int(out_segs.value), int(out_doubles.value))
    _native_calls += 1
    return result


def offset_polycurve(segments, normal, distance, corner="Round", trim=True, closed=False):
    """Return exact offset segment specs for a planar joined line/arc polycurve from Rust."""
    global _native_calls
    style = _CORNER_CODES.get(str(corner).lower())
    if style is None:
        raise ValueError(f"unsupported corner style: {corner!r}")
    dist = float(distance)
    if not math.isfinite(dist) or abs(dist) <= 1e-15:
        raise ValueError("offset distance must be finite and non-zero")
    segs = list(segments)
    if not 1 <= len(segs) <= _MAX_VERTS:
        raise ValueError(f"segment count out of bounds: {len(segs)}")
    in_kinds = []
    in_flat = []
    for seg in segs:
        if not seg:
            raise ValueError(f"unsupported polycurve segment spec: {seg!r}")
        kind = seg[0]
        if kind == "line" and len(seg) == 3:
            in_kinds.append(_SEG_LINE)
            pts = (seg[1], seg[2])
        elif kind == "arc" and len(seg) == 4:
            in_kinds.append(_SEG_ARC)
            pts = (seg[1], seg[2], seg[3])
        else:
            raise ValueError(f"unsupported polycurve segment spec: {seg!r}")
        for pt in pts:
            if len(pt) != 3:
                raise ValueError("every point must have 3 coordinates")
            x, y, z = float(pt[0]), float(pt[1]), float(pt[2])
            if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
                raise ValueError("non-finite point coordinate")
            in_flat.extend((x, y, z))
    in_kinds_buf = (ctypes.c_uint32 * len(in_kinds))(*in_kinds)
    in_pts_buf = (ctypes.c_double * len(in_flat))(*in_flat)
    norm_buf = _pack_vec3(normal, "normal")
    fn_polycurve = _binding()[4]

    out_segs = ctypes.c_size_t(0)
    out_doubles = ctypes.c_size_t(0)
    rc = fn_polycurve(
        in_kinds_buf, len(in_kinds), in_pts_buf, len(in_flat),
        norm_buf, dist, style, 1 if trim else 0, 1 if closed else 0,
        None, 0, ctypes.byref(out_segs),
        None, 0, ctypes.byref(out_doubles),
    )
    if rc != _ERR_SHORT:
        raise ValueError(f"native polycurve offset rejected input (status {rc})")

    need_segs = int(out_segs.value)
    need_doubles = int(out_doubles.value)
    if need_segs == 0 or need_doubles == 0:
        raise NativeOffsetCornersError("native polycurve offset returned empty sizing")

    kinds_buf = (ctypes.c_uint32 * need_segs)()
    pts_buf = (ctypes.c_double * need_doubles)()
    rc = fn_polycurve(
        in_kinds_buf, len(in_kinds), in_pts_buf, len(in_flat),
        norm_buf, dist, style, 1 if trim else 0, 1 if closed else 0,
        kinds_buf, need_segs, ctypes.byref(out_segs),
        pts_buf, need_doubles, ctypes.byref(out_doubles),
    )
    if rc != _OK:
        raise NativeOffsetCornersError(f"native polycurve offset failed on fill pass ({rc})")
    result = _unpack_segments(kinds_buf, pts_buf, int(out_segs.value), int(out_doubles.value))
    _native_calls += 1
    return result


def offset_cap(p0, p1, outward_tangent, cap="Flat"):
    """Return an exact open-end cap spec (``'line'`` or ``'arc'``) from Rust."""
    global _native_calls
    code = _CAP_CODES.get(str(cap).lower())
    if code is None:
        raise ValueError(f"unsupported cap style: {cap!r}")
    b0 = _pack_vec3(p0, "p0")
    b1 = _pack_vec3(p1, "p1")
    bt = _pack_vec3(outward_tangent, "outward_tangent")
    fn_cap = _binding()[1]

    out_kind = ctypes.c_uint32(0)
    out_doubles = ctypes.c_size_t(0)
    pts_buf = (ctypes.c_double * 9)()
    rc = fn_cap(b0, b1, bt, code, ctypes.byref(out_kind), pts_buf, 9, ctypes.byref(out_doubles))
    if rc != _OK:
        raise ValueError(f"native offset cap rejected input (status {rc})")
    segs = _unpack_segments([out_kind.value], pts_buf, 1, int(out_doubles.value))
    _native_calls += 1
    return segs[0]


def offset_loose_polyline(verts, normal, distance, closed=False):
    """Offset each polyline segment independently in Rust (segments break at corners)."""
    global _native_calls
    dist = float(distance)
    if not math.isfinite(dist) or abs(dist) <= 1e-15:
        raise ValueError("offset distance must be finite and non-zero")
    vert_count, vert_buf = _pack_points(verts)
    norm_buf = _pack_vec3(normal, "normal")
    fn_loose_poly = _binding()[3]

    out_doubles = ctypes.c_size_t(0)
    rc = fn_loose_poly(
        vert_buf, vert_count, norm_buf, dist, 1 if closed else 0,
        None, 0, ctypes.byref(out_doubles),
    )
    if rc != _ERR_SHORT:
        raise ValueError(f"native loose polyline offset rejected input (status {rc})")
    need_doubles = int(out_doubles.value)
    if need_doubles == 0 or need_doubles % 6 != 0:
        raise NativeOffsetCornersError("native loose polyline offset returned invalid sizing")
    pts_buf = (ctypes.c_double * need_doubles)()
    rc = fn_loose_poly(
        vert_buf, vert_count, norm_buf, dist, 1 if closed else 0,
        pts_buf, need_doubles, ctypes.byref(out_doubles),
    )
    if rc != _OK:
        raise NativeOffsetCornersError(f"native loose polyline offset failed on fill pass ({rc})")
    actual = int(out_doubles.value)
    if actual != need_doubles:
        raise NativeOffsetCornersError("native loose polyline offset returned mismatched length")
    segs = []
    for i in range(0, actual, 6):
        vals = [float(pts_buf[i + k]) for k in range(6)]
        if not all(math.isfinite(v) for v in vals):
            raise NativeOffsetCornersError("non-finite coordinate returned from native core")
        segs.append(("line", (vals[0], vals[1], vals[2]), (vals[3], vals[4], vals[5])))
    _native_calls += 1
    return segs


def offset_loose_points(points, tangents, normal, distance, closed=False):
    """Offset smooth NURBS control points along Greville edit-point offset normals in Rust."""
    global _native_calls
    dist = float(distance)
    if not math.isfinite(dist):
        raise ValueError("offset distance must be finite")
    count, pts_buf = _pack_points(points)
    tan_count, tan_buf = _pack_points(tangents)
    if tan_count != count:
        raise ValueError("tangents length must match points length")
    norm_buf = _pack_vec3(normal, "normal")
    fn_loose = _binding()[2]

    need = count * 3
    out_buf = (ctypes.c_double * need)()
    out_doubles = ctypes.c_size_t(0)
    rc = fn_loose(
        pts_buf, tan_buf, count, norm_buf, dist, 1 if closed else 0,
        out_buf, need, ctypes.byref(out_doubles),
    )
    if rc != _OK:
        raise ValueError(f"native loose offset rejected input (status {rc})")
    if int(out_doubles.value) != need:
        raise NativeOffsetCornersError("native loose offset returned mismatched length")
    result = []
    for i in range(count):
        x, y, z = float(out_buf[i * 3]), float(out_buf[i * 3 + 1]), float(out_buf[i * 3 + 2])
        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(z)):
            raise NativeOffsetCornersError("native loose offset returned non-finite coordinate")
        result.append((x, y, z))
    _native_calls += 1
    return result


def offset_loose_nurbs(cvs, knots, degree, rational, normal, distance):
    """Solve Greville edit-point Loose=Yes NURBS offset in Rust, preserving degree, knots, and weights."""
    global _native_calls
    deg = int(degree)
    if not 1 <= deg < 32:
        raise ValueError(f"NURBS degree out of bounds: {degree}")
    cv_list = list(cvs)
    knot_list = [float(k) for k in knots]
    cv_count = len(cv_list)
    if cv_count <= deg or cv_count > _MAX_VERTS:
        raise ValueError(f"control-point count out of bounds: {cv_count}")
    if len(knot_list) != cv_count + deg - 1:
        raise ValueError("knot count must match cv_count + degree - 1")
    if not all(math.isfinite(k) for k in knot_list):
        raise ValueError("non-finite knot value")
    flat_cvs = []
    for cv in cv_list:
        if len(cv) != 4:
            raise ValueError("every homogeneous CV must have 4 coordinates")
        vals = (float(cv[0]), float(cv[1]), float(cv[2]), float(cv[3]))
        if not all(math.isfinite(v) for v in vals) or vals[3] <= 0.0:
            raise ValueError("invalid homogeneous CV coordinate or weight")
        flat_cvs.extend(vals)
    dist = float(distance)
    if not math.isfinite(dist):
        raise ValueError("offset distance must be finite")
    norm_buf = _pack_vec3(normal, "normal")
    cv_buf = (ctypes.c_double * len(flat_cvs))(*flat_cvs)
    knot_buf = (ctypes.c_double * len(knot_list))(*knot_list)
    need = cv_count * 4
    out_buf = (ctypes.c_double * need)()
    out_doubles = ctypes.c_size_t(0)
    rc = _binding()[5](
        cv_buf, cv_count, knot_buf, len(knot_list),
        deg, 1 if rational else 0, norm_buf, dist,
        out_buf, need, ctypes.byref(out_doubles),
    )
    if rc != _OK:
        raise ValueError(f"native loose NURBS offset rejected input (status {rc})")
    if int(out_doubles.value) != need:
        raise NativeOffsetCornersError("native loose NURBS offset returned mismatched length")
    result = []
    for i in range(cv_count):
        base = i * 4
        cv = (float(out_buf[base]), float(out_buf[base + 1]),
              float(out_buf[base + 2]), float(out_buf[base + 3]))
        if not all(math.isfinite(v) for v in cv):
            raise NativeOffsetCornersError("native loose NURBS offset returned non-finite CV")
        result.append(cv)
    _native_calls += 1
    return result


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
