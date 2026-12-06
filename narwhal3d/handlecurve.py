"""Chained cubic Bézier handles materialized as one NURBS curve."""
from __future__ import annotations

import array
import ctypes as C
import math
import os
from pathlib import Path
import sys
import threading

_ENV = "NARWHAL_PURE_CORE"
_MAX_OUTPUT_DOUBLES = 450_003
_MAX_PREVIEW_DOUBLES = 150_000_000
_lock = threading.Lock()
_cache = None
_native_calls = 0

SEAM_OPEN = 0
SEAM_SMOOTH_CLOSED = 1
SEAM_SHARP_CLOSED = 2
SEAM_NONE = 255

PROMPT_CURVE_POINT = 0
PROMPT_HANDLE_LOCATION = 1
PROMPT_NEXT_CURVE_POINT = 2

ACTION_QUERY = 0
ACTION_PICK_POINT = 1
ACTION_TOGGLE_PERSISTENT_CLOSE = 2
ACTION_CLOSE = 3
ACTION_SHARP = 4
ACTION_ENTER = 5
ACTION_UNDO = 6

_SEAM_MAP = {
    "open": SEAM_OPEN,
    "smooth": SEAM_SMOOTH_CLOSED,
    "smooth_closed": SEAM_SMOOTH_CLOSED,
    "sharp": SEAM_SHARP_CLOSED,
    "sharp_closed": SEAM_SHARP_CLOSED,
    SEAM_OPEN: SEAM_OPEN,
    SEAM_SMOOTH_CLOSED: SEAM_SMOOTH_CLOSED,
    SEAM_SHARP_CLOSED: SEAM_SHARP_CLOSED,
}


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    if sys.platform == "darwin":
        return "libnarwhal_pure_core.dylib"
    return "libnarwhal_pure_core.so"


def _binding():
    global _cache
    explicit = os.environ.get(_ENV)
    key = explicit or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / _library_name()
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            ver = lib.narwhal_pure_core_abi_version
            ver.argtypes, ver.restype = [], C.c_uint32
            if ver() != 1:
                raise RuntimeError("required HandleCurve native ABI version mismatch")
            dp, up, bp = C.POINTER(C.c_double), C.POINTER(C.c_uint64), C.POINTER(C.c_ubyte)

            plan_v1 = lib.narwhal_pure_core_handlecurve_plan_v1
            plan_v1.argtypes = [dp, C.c_size_t, C.c_ubyte, dp, C.c_size_t, dp, C.c_size_t, up, up, up]
            plan_v1.restype = C.c_int32

            plan_v2 = lib.narwhal_pure_core_handlecurve_plan_v2
            plan_v2.argtypes = [dp, C.c_size_t, C.c_ubyte, dp, C.c_size_t, dp, C.c_size_t, up, up, up]
            plan_v2.restype = C.c_int32

            state_v1 = lib.narwhal_pure_core_handlecurve_state_v1
            state_v1.argtypes = [dp, C.c_size_t, C.c_ubyte, C.c_ubyte, C.c_double, C.c_ubyte, dp, bp]
            state_v1.restype = C.c_int32

            preview_v1 = lib.narwhal_pure_core_handlecurve_preview_v1
            preview_v1.argtypes = [dp, C.c_size_t, C.c_ubyte, dp, C.c_ubyte, C.c_size_t, dp, C.c_size_t, up]
            preview_v1.restype = C.c_int32
        except (AttributeError, OSError) as exc:
            raise RuntimeError(f"required HandleCurve native library missing or stale: {path}: {exc}") from exc
        fns = (plan_v1, plan_v2, state_v1, preview_v1)
        _cache = key, fns
        return fns


def _pack_points(values):
    pts = [tuple(map(float, p)) for p in values]
    if any(len(p) != 3 for p in pts):
        raise ValueError("handle curve points must contain three coordinates")
    if not pts:
        return pts, None, None
    flat = array.array("d", (c for p in pts for c in p))
    view = (C.c_double * len(flat)).from_buffer(flat)
    return pts, flat, view


def _normalize_seam_mode(closed=False, seam_mode=None):
    if seam_mode is None:
        return SEAM_SMOOTH_CLOSED if closed else SEAM_OPEN
    if isinstance(seam_mode, bool):
        raise ValueError(f"unknown seam mode: {seam_mode!r}")
    key = seam_mode.lower() if isinstance(seam_mode, str) else seam_mode
    mode = _SEAM_MAP.get(key)
    if mode is None:
        raise ValueError(f"unknown seam mode: {seam_mode!r}")
    if closed and mode == SEAM_OPEN:
        raise ValueError("closed=True conflicts with open seam mode")
    return mode


def plan_handle_curve(values, closed=False, seam_mode=None):
    """Return ``(controls, knots, segments)`` computed by Rust (fail-closed, no fallback)."""
    global _native_calls
    _plan_v1, plan_v2, _state_v1, _preview_v1 = _binding()
    mode = _normalize_seam_mode(closed=closed, seam_mode=seam_mode)
    pts, _flat, in_view = _pack_points(values)
    if len(pts) < 4 or len(pts) % 2:
        raise ValueError("pick a handle for every curve point")
    n_ctrl, n_knot, n_seg = C.c_uint64(0), C.c_uint64(0), C.c_uint64(0)
    try:
        rc = plan_v2(in_view, len(pts), mode, None, 0, None, 0,
                     C.byref(n_ctrl), C.byref(n_knot), C.byref(n_seg))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native size query failed: {exc}") from exc
    if rc == -4:
        raise ValueError("handle curve points must be finite")
    if rc == -5:
        raise ValueError("closing span is degenerate")
    if rc == -2:
        # Count < 4 and odd counts are refused above, so the native input refusal
        # can only be the 100,000-point (50,000 pair) cap in Rust MAX_POINTS.
        raise ValueError("too many points (limit 50,000 anchor/handle pairs)")
    nc, nk, ns = int(n_ctrl.value), int(n_knot.value), int(n_seg.value)
    if (rc != -3 or ns < 1 or nc > _MAX_OUTPUT_DOUBLES or nk > _MAX_OUTPUT_DOUBLES
            or nc != 3 * (3 * ns + 1) or nk != 3 * ns + 3):
        raise RuntimeError(f"HandleCurve native size protocol failure: {rc}")
    controls = array.array("d", [0.0]) * nc
    knots = array.array("d", [0.0]) * nk
    c_view = (C.c_double * nc).from_buffer(controls)
    k_view = (C.c_double * nk).from_buffer(knots)
    try:
        rc = plan_v2(in_view, len(pts), mode, c_view, nc, k_view, nk,
                     C.byref(n_ctrl), C.byref(n_knot), C.byref(n_seg))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native call failed: {exc}") from exc
    if rc == -4:
        raise ValueError("handle curve points must be finite")
    if rc == -5:
        raise ValueError("closing span is degenerate")
    if (rc != 0 or int(n_ctrl.value) != nc or int(n_knot.value) != nk or int(n_seg.value) != ns
            or any(not math.isfinite(x) for x in controls) or any(not math.isfinite(x) for x in knots)):
        raise RuntimeError(f"HandleCurve native protocol failure: {rc}")
    used_knots = tuple(knots)
    if used_knots != tuple(sorted(used_knots)) or used_knots[:3] != (0.0, 0.0, 0.0) or used_knots[-3:] != (1.0, 1.0, 1.0):
        raise RuntimeError("HandleCurve native returned an invalid knot vector")
    _native_calls += 1
    return tuple(zip(controls[0::3], controls[1::3], controls[2::3])), used_knots, ns


def step_state(values, action, event_point=None, auto_close=False, persistent_close=False, auto_close_tol=0.01):
    """Evaluate one HandleCurve session step/query in Rust.

    Returns ``(rc, prompt_kind, can_close, preview_seam, done, commit_seam, keep_point)``.
    """
    global _native_calls
    _plan_v1, _plan_v2, state_v1, _preview_v1 = _binding()
    tol = float(auto_close_tol)
    if not math.isfinite(tol) or tol <= 0.0:
        raise ValueError("auto_close_tol must be finite and positive")
    pts, _flat, in_view = _pack_points(values)
    ev_view = None
    if action == ACTION_PICK_POINT:
        if event_point is None:
            raise ValueError("event_point is required for ACTION_PICK_POINT")
        ev = tuple(map(float, event_point))
        if len(ev) != 3:
            raise ValueError("handle curve points must contain three coordinates")
        ev_buf = (C.c_double * 3)(*ev)
        ev_view = ev_buf
    out = (C.c_ubyte * 6)()
    try:
        rc = state_v1(
            in_view, len(pts),
            1 if auto_close else 0,
            1 if persistent_close else 0,
            tol,
            int(action),
            ev_view,
            out,
        )
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native state call failed: {exc}") from exc
    if rc == -1:
        raise RuntimeError("HandleCurve native state pointer protocol failure")
    _native_calls += 1
    return int(rc), int(out[0]), bool(out[1]), int(out[2]), bool(out[3]), int(out[4]), bool(out[5])


def query_state(values, auto_close=False, persistent_close=False, auto_close_tol=0.01):
    """Return ``(prompt_kind, can_close, preview_seam)`` for current picks."""
    rc, prompt_kind, can_close, preview_seam, _done, _commit_seam, _keep = step_state(
        values,
        ACTION_QUERY,
        auto_close=auto_close,
        persistent_close=persistent_close,
        auto_close_tol=auto_close_tol,
    )
    if rc != 0:
        raise ValueError(f"invalid HandleCurve query state ({rc})")
    return prompt_kind, can_close, preview_seam


def preview_polyline(values, cursor=None, persistent_close=False, samples_per_span=16):
    """Return sampled preview curve points from Rust (honoring PersistentClose)."""
    global _native_calls
    _plan_v1, _plan_v2, _state_v1, preview_v1 = _binding()
    pts, _flat, in_view = _pack_points(values)
    has_cursor = 1 if cursor is not None else 0
    cur_view = None
    if has_cursor:
        cur = tuple(map(float, cursor))
        if len(cur) != 3:
            raise ValueError("handle curve cursor must contain three coordinates")
        cur_view = (C.c_double * 3)(*cur)
    n_pts = C.c_uint64(0)
    try:
        rc = preview_v1(
            in_view, len(pts), has_cursor, cur_view,
            1 if persistent_close else 0, int(samples_per_span),
            None, 0, C.byref(n_pts),
        )
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native preview size query failed: {exc}") from exc
    if rc == -4:
        raise ValueError("handle curve points must be finite")
    if rc == -2:
        raise ValueError("invalid handle curve preview input")
    count = int(n_pts.value)
    if rc == 0 and count == 0:
        _native_calls += 1
        return []
    if rc != -3 or count == 0 or count > _MAX_PREVIEW_DOUBLES or count % 3:
        raise RuntimeError(f"HandleCurve native preview size protocol failure: {rc}")
    out = array.array("d", [0.0]) * count
    out_view = (C.c_double * count).from_buffer(out)
    try:
        rc = preview_v1(
            in_view, len(pts), has_cursor, cur_view,
            1 if persistent_close else 0, int(samples_per_span),
            out_view, count, C.byref(n_pts),
        )
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise RuntimeError(f"HandleCurve native preview call failed: {exc}") from exc
    if rc == -4:
        raise ValueError("handle curve points must be finite")
    if rc != 0 or int(n_pts.value) != count or any(not math.isfinite(x) for x in out):
        raise RuntimeError(f"HandleCurve native preview protocol failure: {rc}")
    _native_calls += 1
    return list(zip(out[0::3], out[1::3], out[2::3]))


def make_handle_curve(values, closed=False, seam_mode=None):
    import rhino3dm as r3
    controls, knots, _segments = plan_handle_curve(values, closed=closed, seam_mode=seam_mode)
    curve = r3.NurbsCurve(3, False, 4, len(controls))
    for i, p in enumerate(controls):
        curve.Points[i] = r3.Point4d(*p, 1.0)
    for i, knot in enumerate(knots):
        curve.Knots[i] = knot
    if not curve.IsValid:
        raise ValueError("handle curve construction produced an invalid NURBS")
    return curve


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
