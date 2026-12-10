"""Required Rust-backed Sweep1/Sweep2 station frames and scaling adapter.

Python owns only curve extraction (`nurbs_data`), ctypes marshalling, and host
error mapping. All arc-length stationing, Freeform double-reflection RMF,
Roadlike fixed-up framing, and Sweep2 correspondence/scaling execute in
``native/pure_core/src/sweep_frames.rs``; no Python fallback remains.
"""
from __future__ import annotations

import array
import ctypes as C
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_FRAME_STRIDE = 12
_MAX_EXPLICIT_STATIONS = 4096
_STATUS_OK = 0
_STATUS_SHORT = 1
_STYLE_CODES = {"freeform": 0, "roadlike": 1}
_DP = C.POINTER(C.c_double)
_SIZEP = C.POINTER(C.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeSweepFramesUnavailable(RuntimeError):
    """Required native sweep-frames library is missing, stale, or failed ABI checks."""


def _library_name() -> str:
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeSweepFramesUnavailable(
            "NARWHAL_PURE_CORE is empty; refusing to fall back to packaged library"
        )
    return ("env", explicit)


def _bindings():
    global _cache
    sig = _signature_from_env()
    if _cache is not None and _cache[0] == sig:
        return _cache[1]
    path = (
        Path(sig[1]).expanduser()
        if sig[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == sig:
            return _cache[1]
        try:
            if not path.is_file():
                raise OSError(f"library not found: {path}")
            lib = C.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], C.c_uint32
            if ver() != _ABI_VERSION:
                raise NativeSweepFramesUnavailable(f"sweep_frames native ABI mismatch: {path}")

            st_fn = lib.narwhal_pure_core_sweep_rail_stations_v1
            st_fn.argtypes = [
                C.c_size_t, _DP, C.c_size_t, _DP, C.c_size_t, C.c_ubyte, C.c_ubyte,
                C.c_size_t, C.c_double, _DP, C.c_size_t, _DP, C.c_size_t, _SIZEP,
            ]
            st_fn.restype = C.c_int32

            s1_fn = lib.narwhal_pure_core_sweep1_frames_v1
            s1_fn.argtypes = [
                C.c_size_t, _DP, C.c_size_t, _DP, C.c_size_t, C.c_ubyte, C.c_ubyte,
                C.c_uint32, C.c_ubyte, _DP, C.c_size_t, C.c_double,
                _DP, C.c_size_t, _DP, C.c_size_t, _SIZEP,
            ]
            s1_fn.restype = C.c_int32

            s2_fn = lib.narwhal_pure_core_sweep2_frames_v1
            s2_fn.argtypes = [
                C.c_size_t, _DP, C.c_size_t, _DP, C.c_size_t, C.c_ubyte, C.c_ubyte,
                C.c_size_t, _DP, C.c_size_t, _DP, C.c_size_t, C.c_ubyte, C.c_ubyte,
                _DP, _DP, C.c_size_t, C.c_double,
                _DP, C.c_size_t, _DP, C.c_size_t, _DP, C.c_size_t, _SIZEP,
            ]
            s2_fn.restype = C.c_int32
        except NativeSweepFramesUnavailable:
            raise
        except (AttributeError, OSError) as exc:
            raise NativeSweepFramesUnavailable(
                f"required sweep_frames native library missing or stale: {path}: {exc}"
            ) from exc
        fns = (st_fn, s1_fn, s2_fn, lib)
        _cache = (sig, fns)
        return fns


def _doubles(values):
    arr = values if isinstance(values, array.array) and values.typecode == "d" else array.array("d", values)
    return arr, (C.c_double * len(arr)).from_buffer(arr)


def _unpack_frame(buf, offset=0):
    return (
        (buf[offset], buf[offset + 1], buf[offset + 2]),
        (buf[offset + 3], buf[offset + 4], buf[offset + 5]),
        (buf[offset + 6], buf[offset + 7], buf[offset + 8]),
        (buf[offset + 9], buf[offset + 10], buf[offset + 11]),
    )


def _raise_error(code, style=None):
    if code == -4:
        raise ValueError(
            f"sweep frame style '{style}' not implemented; only 'Freeform' "
            f"(rotation-minimising) and 'Roadlike' (fixed up-axis) are built"
        )
    messages = {
        -5: "sweep: the rail has no tangent at a station",
        -6: "sweep (Roadlike): the up axis is degenerate",
        -7: "sweep (Roadlike): the rail tangent is parallel to the up axis, so "
            "the frame is under-defined -- choose a different up axis",
        -8: "sweep2: the section's endpoints coincide, so it cannot span two rails "
            "(its start follows rail A and its end follows rail B)",
        -9: "sweep2: the two rails meet at a station, so the section has zero width there",
    }
    if code in messages:
        raise ValueError(messages[code])
    raise NativeSweepFramesUnavailable(f"sweep_frames native protocol failure ({code})")


def _curve_spec(rail):
    try:
        from . import nurbs_data
    except ImportError:
        import nurbs_data
    is_linear = False
    try:
        is_linear = bool(rail.IsLinear(1e-9))
    except Exception:  # noqa: BLE001
        pass
    nurbs = rail if type(rail).__name__ == "NurbsCurve" else rail.ToNurbsCurve()
    order, rational, knots, cvs = nurbs_data.arrays(nurbs)
    return order, rational, knots, cvs, is_linear


def _default_tol():
    try:
        from . import units
        return float(units.document_tolerance())
    except Exception:  # noqa: BLE001
        return 1e-6


def _validated_req(stations):
    if stations is None:
        return 0
    req = max(2, int(stations))
    if req > _MAX_EXPLICIT_STATIONS:
        raise ValueError(f"sweep station count {req} exceeds limit ({_MAX_EXPLICIT_STATIONS})")
    return req


def _validated_cvs(cvs):
    arr, ptr = _doubles(cvs)
    if len(arr) == 0 or len(arr) % 4 != 0:
        raise ValueError(f"invalid packed CV length {len(arr)}: must be a positive multiple of 4")
    return arr, ptr


def rail_stations_raw(order, rational, knots, cvs, is_linear=False, stations=None, tolerance=1e-9):
    """Return ``(params, rail_up)`` from raw NURBS arrays via Rust."""
    global _native_calls
    req = _validated_req(stations)
    st_fn, _, _, _ = _bindings()
    k_arr, k_ptr = _doubles(knots)
    c_arr, c_ptr = _validated_cvs(cvs)
    n_out = C.c_size_t(0)
    cap = req if req else 96
    p_arr = array.array("d", [math.nan]) * cap
    up_arr = array.array("d", [math.nan]) * 3
    rc = st_fn(
        order, k_ptr, len(k_arr), c_ptr, len(c_arr) // 4, int(bool(rational)),
        int(bool(is_linear)), req, float(tolerance),
        (C.c_double * cap).from_buffer(p_arr), cap,
        (C.c_double * 3).from_buffer(up_arr), 3, C.byref(n_out),
    )
    if rc == _STATUS_SHORT:
        cap = n_out.value
        p_arr = array.array("d", [math.nan]) * cap
        rc = st_fn(
            order, k_ptr, len(k_arr), c_ptr, len(c_arr) // 4, int(bool(rational)),
            int(bool(is_linear)), req, float(tolerance),
            (C.c_double * cap).from_buffer(p_arr), cap,
            (C.c_double * 3).from_buffer(up_arr), 3, C.byref(n_out),
        )
    if rc != _STATUS_OK:
        _raise_error(rc)
    n = n_out.value
    _native_calls += 1
    return list(p_arr[:n]), (up_arr[0], up_arr[1], up_arr[2])


def rail_stations(rail, stations=None, tolerance=None):
    """Return ``(params, rail_up)`` for a host curve via Rust."""
    order, rational, knots, cvs, is_linear = _curve_spec(rail)
    tol = _default_tol() if tolerance is None else float(tolerance)
    return rail_stations_raw(order, rational, knots, cvs, is_linear, stations, tol)


def sweep1_frames_raw(order, rational, knots, cvs, is_linear=False, style="Freeform",
                      up=None, stations=None, tolerance=1e-9):
    """Return ``(params, frames)`` from raw NURBS arrays via Rust."""
    global _native_calls
    st_key = str(style).lower()
    if st_key not in _STYLE_CODES:
        _raise_error(-4, style=style)
    req = _validated_req(stations)
    _, s1_fn, _, _ = _bindings()
    k_arr, k_ptr = _doubles(knots)
    c_arr, c_ptr = _validated_cvs(cvs)
    if st_key == "roadlike" and up is not None:
        u_arr, u_ptr = _doubles((float(up[0]), float(up[1]), float(up[2])))
        has_up = 1
    else:
        u_arr, u_ptr, has_up = None, _DP(), 0
    n_out = C.c_size_t(0)
    cap = req if req else 96
    f_arr = array.array("d", [math.nan]) * (cap * _FRAME_STRIDE)
    p_arr = array.array("d", [math.nan]) * cap
    rc = s1_fn(
        order, k_ptr, len(k_arr), c_ptr, len(c_arr) // 4, int(bool(rational)),
        int(bool(is_linear)), _STYLE_CODES[st_key], has_up, u_ptr, req, float(tolerance),
        (C.c_double * (cap * _FRAME_STRIDE)).from_buffer(f_arr), cap * _FRAME_STRIDE,
        (C.c_double * cap).from_buffer(p_arr), cap, C.byref(n_out),
    )
    if rc == _STATUS_SHORT:
        cap = n_out.value
        f_arr = array.array("d", [math.nan]) * (cap * _FRAME_STRIDE)
        p_arr = array.array("d", [math.nan]) * cap
        rc = s1_fn(
            order, k_ptr, len(k_arr), c_ptr, len(c_arr) // 4, int(bool(rational)),
            int(bool(is_linear)), _STYLE_CODES[st_key], has_up, u_ptr, req, float(tolerance),
            (C.c_double * (cap * _FRAME_STRIDE)).from_buffer(f_arr), cap * _FRAME_STRIDE,
            (C.c_double * cap).from_buffer(p_arr), cap, C.byref(n_out),
        )
    del u_arr
    if rc != _STATUS_OK:
        _raise_error(rc, style=style)
    n = n_out.value
    frames = [_unpack_frame(f_arr, i * _FRAME_STRIDE) for i in range(n)]
    _native_calls += 1
    return list(p_arr[:n]), frames


def sweep1_frames(rail, style="Freeform", up=None, stations=None, tolerance=None):
    """Return ``(params, frames)`` for a host rail curve via Rust."""
    st_key = str(style).lower()
    if st_key not in _STYLE_CODES:
        _raise_error(-4, style=style)
    order, rational, knots, cvs, is_linear = _curve_spec(rail)
    tol = _default_tol() if tolerance is None else float(tolerance)
    return sweep1_frames_raw(order, rational, knots, cvs, is_linear, style, up, stations, tol)


def sweep2_frames_raw(spec_a, spec_b, section_start, section_end, stations=None, tolerance=1e-9):
    """Return ``(base_frame, frames, scales)`` from raw NURBS specs via Rust."""
    global _native_calls
    req = _validated_req(stations)
    _, _, s2_fn, _ = _bindings()
    oa, ra, ka, ca, la = spec_a
    ob, rb, kb, cb, lb = spec_b
    ka_arr, ka_ptr = _doubles(ka)
    ca_arr, ca_ptr = _validated_cvs(ca)
    kb_arr, kb_ptr = _doubles(kb)
    cb_arr, cb_ptr = _validated_cvs(cb)
    s0_arr, s0_ptr = _doubles((float(section_start[0]), float(section_start[1]), float(section_start[2])))
    s1_arr, s1_ptr = _doubles((float(section_end[0]), float(section_end[1]), float(section_end[2])))
    n_out = C.c_size_t(0)
    cap = req if req else 96
    bf_arr = array.array("d", [math.nan]) * _FRAME_STRIDE
    f_arr = array.array("d", [math.nan]) * (cap * _FRAME_STRIDE)
    sc_arr = array.array("d", [math.nan]) * cap
    rc = s2_fn(
        oa, ka_ptr, len(ka_arr), ca_ptr, len(ca_arr) // 4, int(bool(ra)), int(bool(la)),
        ob, kb_ptr, len(kb_arr), cb_ptr, len(cb_arr) // 4, int(bool(rb)), int(bool(lb)),
        s0_ptr, s1_ptr, req, float(tolerance),
        (C.c_double * _FRAME_STRIDE).from_buffer(bf_arr), _FRAME_STRIDE,
        (C.c_double * (cap * _FRAME_STRIDE)).from_buffer(f_arr), cap * _FRAME_STRIDE,
        (C.c_double * cap).from_buffer(sc_arr), cap, C.byref(n_out),
    )
    if rc == _STATUS_SHORT:
        cap = n_out.value
        f_arr = array.array("d", [math.nan]) * (cap * _FRAME_STRIDE)
        sc_arr = array.array("d", [math.nan]) * cap
        rc = s2_fn(
            oa, ka_ptr, len(ka_arr), ca_ptr, len(ca_arr) // 4, int(bool(ra)), int(bool(la)),
            ob, kb_ptr, len(kb_arr), cb_ptr, len(cb_arr) // 4, int(bool(rb)), int(bool(lb)),
            s0_ptr, s1_ptr, req, float(tolerance),
            (C.c_double * _FRAME_STRIDE).from_buffer(bf_arr), _FRAME_STRIDE,
            (C.c_double * (cap * _FRAME_STRIDE)).from_buffer(f_arr), cap * _FRAME_STRIDE,
            (C.c_double * cap).from_buffer(sc_arr), cap, C.byref(n_out),
        )
    del s0_arr, s1_arr
    if rc != _STATUS_OK:
        _raise_error(rc)
    n = n_out.value
    base_frame = _unpack_frame(bf_arr, 0)
    frames = [_unpack_frame(f_arr, i * _FRAME_STRIDE) for i in range(n)]
    _native_calls += 1
    return base_frame, frames, list(sc_arr[:n])


def sweep2_frames(rail_a, rail_b, section_start, section_end, stations=None, tolerance=None):
    """Return ``(base_frame, frames, scales)`` for two host rail curves via Rust."""
    spec_a = _curve_spec(rail_a)
    spec_b = _curve_spec(rail_b)
    tol = _default_tol() if tolerance is None else float(tolerance)
    return sweep2_frames_raw(spec_a, spec_b, section_start, section_end, stations, tol)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
