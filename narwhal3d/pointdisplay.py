"""Thin ctypes adapter for 2-D point markers and control-polygon buffers in Rust."""
from __future__ import annotations

import array
import ctypes
import os
import sys
import threading
from pathlib import Path

SIMPLE, CONTROL_POINT, ACTIVE_POINT = "Simple", "ControlPoint", "ActivePoint"
ROUND_SIMPLE, ROUND_CONTROL_POINT, ROUND_ACTIVE_POINT = (
    "RoundSimple", "RoundControlPoint", "RoundActivePoint")
X_SHAPE = "X"
POINT_OBJECT_STYLES = (ROUND_CONTROL_POINT, CONTROL_POINT, ROUND_SIMPLE, SIMPLE)
STYLES = (SIMPLE, CONTROL_POINT, ACTIVE_POINT, ROUND_SIMPLE,
          ROUND_CONTROL_POINT, ROUND_ACTIVE_POINT, X_SHAPE)
DEFAULT_POINT_STYLE = ROUND_CONTROL_POINT
CONTROL_POINT_STYLE = CONTROL_POINT
ACTIVE_CONTROL_POINT_STYLE = ACTIVE_POINT
DEFAULT_SIZE_PX = 7.0
CIRCLE_SEGMENTS = 12
CROSSHAIR_SCALE = 2.0
CONTROL_POLYGON_DASH_PX = 4.0
CONTROL_POLYGON_GAP_PX = 4.0

_STYLE_CODE = {s: i for i, s in enumerate(STYLES)}
_ABI, _ENV, _OK, _SHORT = 1, "NARWHAL_PURE_CORE", 0, 1
_DP, _FP, _BP = ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_float), ctypes.POINTER(ctypes.c_uint8)
_U32P, _I32P, _U64P = ctypes.POINTER(ctypes.c_uint32), ctypes.POINTER(ctypes.c_int32), ctypes.POINTER(ctypes.c_uint64)
_SZ, _SZP = ctypes.c_size_t, ctypes.POINTER(ctypes.c_size_t)
_C_U32, _C_U8, _C_F64, _C_I32 = ctypes.c_uint32, ctypes.c_uint8, ctypes.c_double, ctypes.c_int32

_EXPORTS = {
    "narwhal_pure_core_pointdisplay_marker_v1": [_C_U32, _C_F64, _C_F64, _C_F64, _DP, _SZ, _SZP, _DP, _SZ, _SZP],
    "narwhal_pure_core_pointdisplay_marker_template_v1": [_C_U32, _C_F64, _DP, _SZ, _SZP, _U32P, _SZ, _SZP, _U32P, _SZ, _SZP],
    "narwhal_pure_core_pointdisplay_dashed_polyline_v1": [_DP, _BP, _SZ, _C_F64, _C_F64, _DP, _SZ, _SZP],
    "narwhal_pure_core_pointdisplay_dash_phases_v1": [_DP, _BP, _BP, _SZ, _C_F64, _U64P, _DP, _DP, _SZ, _SZP],
    "narwhal_pure_core_pointdisplay_split_polygon_runs_v1": [_SZ, _C_U8, _U32P, _SZ, _U32P, _SZ, _SZP],
    "narwhal_pure_core_pointdisplay_apply_ride_v1": [_DP, _BP, _SZ, _DP, _DP, _SZ],
    "narwhal_pure_core_pointdisplay_pack_marker_batch_v1": [
        _DP, _SZ, _C_U32, _C_F64, _FP, _FP, _SZ, _SZP, _FP, _SZ, _SZP,
        _FP, _SZ, _SZP, _I32P, _SZ, _SZP, _I32P, _SZ, _SZP, _FP, _FP],
    "narwhal_pure_core_pointdisplay_pack_polygon_batch_v1": [
        _DP, _BP, _SZ, _DP, _C_F64, _C_F64, _C_F64, _FP, _SZ, _FP, _SZ, _FP, _SZ, _SZP],
}

_lock = threading.Lock()
_cache: tuple[str, object | None, str] | None = None


class PointDisplayCoreUnavailable(RuntimeError):
    """Required native pure_core pointdisplay library is missing, stale, or invalid."""


def _lib_name() -> str:
    return ("narwhal_pure_core.dll" if sys.platform == "win32"
            else "libnarwhal_pure_core.dylib" if sys.platform == "darwin"
            else "libnarwhal_pure_core.so")


def _reset_for_tests() -> None:
    global _cache
    with _lock:
        _cache = None


def _require_lib():
    global _cache
    explicit = os.environ.get(_ENV)
    key = explicit or "<packaged>"
    entry = _cache
    if entry is not None and entry[0] == key:
        if entry[1] is None:
            raise PointDisplayCoreUnavailable(entry[2])
        return entry[1]
    with _lock:
        entry = _cache
        if entry is not None and entry[0] == key:
            if entry[1] is None:
                raise PointDisplayCoreUnavailable(entry[2])
            return entry[1]
        path = (Path(explicit).expanduser() if explicit
                else Path(__file__).resolve().parent / "native" / _lib_name())
        if not path.is_file():
            err = f"narwhal_pure_core library not found at {path}"
            _cache = (key, None, err)
            raise PointDisplayCoreUnavailable(err)
        try:
            lib = ctypes.CDLL(str(path))
            lib.narwhal_pure_core_abi_version.argtypes = []
            lib.narwhal_pure_core_abi_version.restype = _C_U32
            abi = int(lib.narwhal_pure_core_abi_version())
            if abi != _ABI:
                err = f"narwhal_pure_core ABI mismatch at {path}: {abi} != {_ABI}"
                _cache = (key, None, err)
                raise PointDisplayCoreUnavailable(err)
            for name, argtypes in _EXPORTS.items():
                if not hasattr(lib, name):
                    err = f"narwhal_pure_core at {path} lacks export {name}"
                    _cache = (key, None, err)
                    raise PointDisplayCoreUnavailable(err)
                fn = getattr(lib, name)
                fn.argtypes, fn.restype = argtypes, _C_I32
        except PointDisplayCoreUnavailable:
            raise
        except (AttributeError, OSError, ValueError) as exc:
            err = f"failed loading narwhal_pure_core at {path}: {exc}"
            _cache = (key, None, err)
            raise PointDisplayCoreUnavailable(err) from exc
        _cache = (key, lib, "")
        return lib


def _np():
    try:
        import numpy as np
        return np
    except ModuleNotFoundError:
        return None


def _style_id(style) -> int:
    code = _STYLE_CODE.get(style)
    if code is None:
        raise ValueError(f"Unknown point style: {style!r}")
    return code


def _buf(arr, ctype):
    return (ctype * len(arr)).from_buffer(arr) if len(arr) else None


def is_round(style):
    return style in (ROUND_SIMPLE, ROUND_CONTROL_POINT, ROUND_ACTIVE_POINT)


def has_white_center(style):
    return style in (CONTROL_POINT, ACTIVE_POINT, ROUND_CONTROL_POINT, ROUND_ACTIVE_POINT)


def has_crosshair(style):
    return style in (ACTIVE_POINT, ROUND_ACTIVE_POINT)


def fill_is_white(style):
    return has_white_center(style)


def marker(style, x, y, size_px=DEFAULT_SIZE_PX):
    lib = _require_lib()
    if size_px is None or size_px <= 0:
        return [], []
    sid, fn = _style_id(style), lib.narwhal_pure_core_pointdisplay_marker_v1
    fl, ol = _SZ(0), _SZ(0)
    code = fn(sid, float(x), float(y), float(size_px), None, 0, ctypes.byref(fl), None, 0, ctypes.byref(ol))
    if code == _OK:
        return [], []
    if code != _SHORT:
        raise ValueError(f"marker native error {code}")
    fa, oa = array.array("d", [0.0]) * fl.value, array.array("d", [0.0]) * ol.value
    if fn(sid, float(x), float(y), float(size_px),
          _buf(fa, _C_F64), len(fa), ctypes.byref(fl), _buf(oa, _C_F64), len(oa), ctypes.byref(ol)) != _OK:
        raise ValueError("marker native write failed")
    return ([(fa[i], fa[i + 1]) for i in range(0, len(fa), 2)],
            [(oa[i], oa[i + 1]) for i in range(0, len(oa), 2)])


def marker_template(style, size_px=DEFAULT_SIZE_PX):
    lib = _require_lib()
    if size_px is None or size_px <= 0:
        return [], [], []
    sid, fn = _style_id(style), lib.narwhal_pure_core_pointdisplay_marker_template_v1
    ol, tl, ll = _SZ(0), _SZ(0), _SZ(0)
    code = fn(sid, float(size_px), None, 0, ctypes.byref(ol), None, 0, ctypes.byref(tl), None, 0, ctypes.byref(ll))
    if code == _OK:
        return [], [], []
    if code != _SHORT:
        raise ValueError(f"marker_template native error {code}")
    oa, ta, la = array.array("d", [0.0]) * ol.value, array.array("I", [0]) * tl.value, array.array("I", [0]) * ll.value
    if fn(sid, float(size_px), _buf(oa, _C_F64), len(oa), ctypes.byref(ol),
          _buf(ta, _C_U32), len(ta), ctypes.byref(tl), _buf(la, _C_U32), len(la), ctypes.byref(ll)) != _OK:
        raise ValueError("marker_template native write failed")
    return ([(oa[i], oa[i + 1]) for i in range(0, len(oa), 2)],
            [(ta[i], ta[i + 1], ta[i + 2]) for i in range(0, len(ta), 3)],
            [(la[i], la[i + 1]) for i in range(0, len(la), 2)])


def dashed_polyline(points, dash_px=CONTROL_POLYGON_DASH_PX, gap_px=CONTROL_POLYGON_GAP_PX):
    lib = _require_lib()
    pts = list(points or ())
    n = len(pts)
    if n < 2 or dash_px <= 0 or gap_px <= 0:
        return []
    xy, val = array.array("d", [0.0]) * (2 * n), bytearray(n)
    for i, p in enumerate(pts):
        if p is not None:
            val[i], xy[2 * i], xy[2 * i + 1] = 1, float(p[0]), float(p[1])
    xyp, valp = _buf(xy, _C_F64), _buf(val, _C_U8)
    fn, ol = lib.narwhal_pure_core_pointdisplay_dashed_polyline_v1, _SZ(0)
    code = fn(xyp, valp, n, float(dash_px), float(gap_px), None, 0, ctypes.byref(ol))
    if code == _OK:
        return []
    if code != _SHORT:
        raise ValueError(f"dashed_polyline native error {code}")
    oa = array.array("d", [0.0]) * ol.value
    if fn(xyp, valp, n, float(dash_px), float(gap_px), _buf(oa, _C_F64), len(oa), ctypes.byref(ol)) != _OK:
        raise ValueError("dashed_polyline native write failed")
    return [(oa[i], oa[i + 1]) for i in range(0, len(oa), 2)]


def _in_f64(data, cols: int, np):
    if np is not None:
        a = np.ascontiguousarray(data, dtype=np.float64).reshape(-1, cols)
        return a, (a.ctypes.data_as(_DP) if len(a) else None), len(a)
    a = data if isinstance(data, array.array) and data.typecode == "d" else array.array("d", (float(v) for p in data for v in p))
    return a, _buf(a, _C_F64), len(a) // cols


def _in_u8(data, np):
    if np is not None:
        a = np.ascontiguousarray(data, dtype=np.uint8)
        return a, (a.ctypes.data_as(_BP) if len(a) else None)
    a = bytearray(1 if v else 0 for v in data)
    return a, _buf(a, _C_U8)


def dash_phases(xy, valid, first, period):
    lib, np = _require_lib(), _np()
    fn = lib.narwhal_pure_core_pointdisplay_dash_phases_v1
    xy_k, xyp, n = _in_f64(xy, 2, np)
    if n < 2 or period <= 0:
        return (np.zeros(0, dtype=np.int64), np.zeros(0), np.zeros(0)) if np is not None else ([], [], [])
    v_k, vp = _in_u8(valid, np)
    f_k, fp = _in_u8(first, np)
    ol = _SZ(0)
    code = fn(xyp, vp, fp, n, float(period), None, None, None, 0, ctypes.byref(ol))
    if code == _OK:
        return (np.zeros(0, dtype=np.int64), np.zeros(0), np.zeros(0)) if np is not None else ([], [], [])
    if code != _SHORT:
        raise ValueError(f"dash_phases native error {code}")
    m = ol.value
    if np is not None:
        seg, a0, a1 = np.empty(m, dtype=np.uint64), np.empty(m, dtype=np.float64), np.empty(m, dtype=np.float64)
        s_p, a0_p, a1_p = seg.ctypes.data_as(_U64P), a0.ctypes.data_as(_DP), a1.ctypes.data_as(_DP)
    else:
        seg, a0, a1 = array.array("Q", [0]) * m, array.array("d", [0.0]) * m, array.array("d", [0.0]) * m
        s_p, a0_p, a1_p = _buf(seg, ctypes.c_uint64), _buf(a0, _C_F64), _buf(a1, _C_F64)
    if fn(xyp, vp, fp, n, float(period), s_p, a0_p, a1_p, m, ctypes.byref(ol)) != _OK:
        raise ValueError("dash_phases native write failed")
    del xy_k, v_k, f_k
    return (seg.astype(np.int64, copy=False), a0, a1) if np is not None else (list(seg), list(a0), list(a1))


def split_polygon_runs(point_count: int, closed_duplicate: bool, flat_edges):
    lib = _require_lib()
    ea = array.array("I", (int(v) for pair in flat_edges for v in pair))
    ep, ec = _buf(ea, _C_U32), len(ea) // 2
    fn, ol = lib.narwhal_pure_core_pointdisplay_split_polygon_runs_v1, _SZ(0)
    code = fn(int(point_count), 1 if closed_duplicate else 0, ep, ec, None, 0, ctypes.byref(ol))
    if code == _OK:
        return []
    if code != _SHORT:
        raise ValueError(f"split_polygon_runs native error {code}")
    ra = array.array("I", [0]) * ol.value
    if fn(int(point_count), 1 if closed_duplicate else 0, ep, ec, _buf(ra, _C_U32), len(ra), ctypes.byref(ol)) != _OK:
        raise ValueError("split_polygon_runs native write failed")
    return [(ra[i], ra[i + 1]) for i in range(0, len(ra), 2)]


def apply_ride(xyz, mask, mat4x4):
    lib, np = _require_lib(), _np()
    xyz_k, xyzp, n = _in_f64(xyz, 3, np)
    if n == 0:
        return xyz_k if np is not None else []
    m_k, mp = _in_u8(mask, np)
    mat_k, matp, _ = _in_f64(mat4x4, 4, np)
    out = np.empty((n, 3), dtype=np.float64) if np is not None else array.array("d", [0.0]) * (3 * n)
    outp = out.ctypes.data_as(_DP) if np is not None else _buf(out, _C_F64)
    if lib.narwhal_pure_core_pointdisplay_apply_ride_v1(xyzp, mp, n, matp, outp, 3 * n) != _OK:
        raise ValueError("apply_ride native error")
    del xyz_k, m_k, mat_k
    return out if np is not None else [(out[3 * i], out[3 * i + 1], out[3 * i + 2]) for i in range(n)]


def pack_marker_batch(xyz, style, size_px=DEFAULT_SIZE_PX, color_rgba=(1.0, 1.0, 1.0, 1.0)):
    """Pack `xyz` into flat `(pos, ofs, arc, tri_idx, line_idx, fill_rgba, line_rgba)` in Rust."""
    lib, np = _require_lib(), _np()
    sid, fn = _style_id(style), lib.narwhal_pure_core_pointdisplay_pack_marker_batch_v1
    xyz_k, xyzp, n = _in_f64(xyz, 3, np)
    col, fill_c, line_c = (ctypes.c_float * 4)(*(float(c) for c in color_rgba)), (ctypes.c_float * 4)(), (ctypes.c_float * 4)()
    pl, ol, al, tl, ll = (_SZ(0) for _ in range(5))
    code = fn(xyzp, n, sid, float(size_px), col, None, 0, ctypes.byref(pl), None, 0, ctypes.byref(ol),
              None, 0, ctypes.byref(al), None, 0, ctypes.byref(tl), None, 0, ctypes.byref(ll), fill_c, line_c)
    if code == _OK:
        return None
    if code != _SHORT:
        raise ValueError(f"pack_marker_batch native error {code}")
    pn, on, an, tn, ln = pl.value, ol.value, al.value, tl.value, ll.value
    if np is not None:
        pos, ofs, arc = np.empty((an, 3), dtype=np.float32), np.empty((an, 2), dtype=np.float32), np.empty(an, dtype=np.float32)
        tri = np.empty((tn // 3, 3), dtype=np.int32) if tn else None
        lin = np.empty((ln // 2, 2), dtype=np.int32) if ln else None
        pp, op, ap = pos.ctypes.data_as(_FP), ofs.ctypes.data_as(_FP), arc.ctypes.data_as(_FP)
        tp = tri.ctypes.data_as(_I32P) if tri is not None else None
        lp = lin.ctypes.data_as(_I32P) if lin is not None else None
    else:
        pos, ofs, arc = array.array("f", [0.0]) * pn, array.array("f", [0.0]) * on, array.array("f", [0.0]) * an
        tri, lin = array.array("i", [0]) * tn, array.array("i", [0]) * ln
        pp, op, ap = _buf(pos, ctypes.c_float), _buf(ofs, ctypes.c_float), _buf(arc, ctypes.c_float)
        tp, lp = _buf(tri, _C_I32), _buf(lin, _C_I32)
    if fn(xyzp, n, sid, float(size_px), col, pp, pn, ctypes.byref(pl), op, on, ctypes.byref(ol),
          ap, an, ctypes.byref(al), tp, tn, ctypes.byref(tl), lp, ln, ctypes.byref(ll), fill_c, line_c) != _OK:
        raise ValueError("pack_marker_batch native write failed")
    del xyz_k
    return pos, ofs, arc, tri, lin, tuple(fill_c), tuple(line_c)


def pack_polygon_batch(xyz, first, persmat, width: float, height: float, period: float):
    """Project control polygons and pack flat `(pos, ofs, arc)` GPU buffers in one Rust call."""
    lib, np = _require_lib(), _np()
    xyz_k, xyzp, n = _in_f64(xyz, 3, np)
    if n < 2 or period <= 0:
        return None
    f_k, fp = _in_u8(first, np)
    mat_k, matp, _ = _in_f64(persmat, 4, np)
    mv, vc = 2 * (n - 1), _SZ(0)
    if np is not None:
        pos, ofs, arc = np.empty((mv, 3), dtype=np.float32), np.empty((mv, 2), dtype=np.float32), np.empty(mv, dtype=np.float32)
        pp, op, ap = pos.ctypes.data_as(_FP), ofs.ctypes.data_as(_FP), arc.ctypes.data_as(_FP)
    else:
        pos, ofs, arc = array.array("f", [0.0]) * (3 * mv), array.array("f", [0.0]) * (2 * mv), array.array("f", [0.0]) * mv
        pp, op, ap = _buf(pos, ctypes.c_float), _buf(ofs, ctypes.c_float), _buf(arc, ctypes.c_float)
    if lib.narwhal_pure_core_pointdisplay_pack_polygon_batch_v1(
            xyzp, fp, n, matp, float(width), float(height), float(period),
            pp, 3 * mv, op, 2 * mv, ap, mv, ctypes.byref(vc)) != _OK:
        raise ValueError("pack_polygon_batch native error")
    del xyz_k, f_k, mat_k
    m = vc.value
    if m == 0:
        return None
    return (pos[:m], ofs[:m], arc[:m]) if np is not None else (pos[:3 * m], ofs[:2 * m], arc[:m])
