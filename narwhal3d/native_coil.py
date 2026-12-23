"""Required Rust coil planner; optional independent catenary/preview adapters.

A finite NURBS cannot be a circular helix exactly, so Rust plans cubic Hermite spans on
the analytic curve and reports the largest deviation it measured. The document geometry
is that one NURBS curve, never the sampled viewport polyline.
"""
from __future__ import annotations

import array
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI = 1
_ENV = "NARWHAL_PURE_CORE"
MAX_TURNS = 1000.0
MAX_SPANS_PER_TURN = 96
_lock = threading.Lock()
_signature = None
_binding = None
_catenary_signature = None
_catenary_binding = None
_catenary_mode_signature = None
_catenary_mode_binding = None
_preview_signature = None
_preview_binding = None
_around_signature = None
_around_binding = None
_native_calls = 0
_native_catenary_calls = 0
_native_around_calls = 0


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _coil_binding():
    global _signature, _binding
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _signature == signature:
        if _binding is None:
            raise RuntimeError("required coil native library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")
        return _binding
    with _lock:
        if _signature == signature:
            if _binding is None:
                raise RuntimeError("required coil native library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")
            return _binding
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        candidates = (Path(explicit).expanduser(),) if explicit else (packaged,)
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI:
                    continue
                fn = library.narwhal_pure_core_coil_plan
                fn.argtypes = [
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.c_double, ctypes.c_double, ctypes.c_double,
                    ctypes.c_ubyte, ctypes.c_double, ctypes.c_ubyte,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_double),
                ]
                fn.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _signature, _binding = signature, fn
            return fn
        _signature, _binding = signature, None
        raise RuntimeError("required coil native library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")


def _catenary_binding_for_library():
    global _catenary_signature, _catenary_binding
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _catenary_signature == signature:
        if _catenary_binding is None:
            raise RuntimeError("required catenary native v2 library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")
        return _catenary_binding
    with _lock:
        if _catenary_signature == signature:
            if _catenary_binding is None:
                raise RuntimeError("required catenary native v2 library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")
            return _catenary_binding
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        candidates = (Path(explicit).expanduser(),) if explicit else (packaged,)
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI:
                    continue
                fn = library.narwhal_pure_core_catenary_plan_v2
                fn.argtypes = [
                    ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_double),
                    ctypes.c_double,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_uint32),
                ]
                fn.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _catenary_signature, _catenary_binding = signature, fn
            return fn
        _catenary_signature, _catenary_binding = signature, None
        raise RuntimeError("required catenary native v2 library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")


def _catenary_mode_binding_for_library():
    global _catenary_mode_signature, _catenary_mode_binding
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _catenary_mode_signature == signature:
        if _catenary_mode_binding is None:
            raise RuntimeError("required catenary mode native v1 library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")
        return _catenary_mode_binding
    with _lock:
        if _catenary_mode_signature == signature:
            if _catenary_mode_binding is None:
                raise RuntimeError("required catenary mode native v1 library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")
            return _catenary_mode_binding
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        candidates = (Path(explicit).expanduser(),) if explicit else (packaged,)
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI:
                    continue
                fn = library.narwhal_pure_core_catenary_mode_plan_v1
                fn.argtypes = [
                    ctypes.c_uint32,
                    ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.c_double,
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.c_double,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_uint64), ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double), ctypes.POINTER(ctypes.c_uint32),
                ]
                fn.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _catenary_mode_signature, _catenary_mode_binding = signature, fn
            return fn
        _catenary_mode_signature, _catenary_mode_binding = signature, None
        raise RuntimeError("required catenary mode native v1 library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")


def _preview_binding_for_library():
    global _preview_signature, _preview_binding
    explicit=os.environ.get(_ENV); signature=explicit or "<packaged>"
    if _preview_signature==signature:return _preview_binding
    with _lock:
        if _preview_signature==signature:return _preview_binding
        _preview_signature,_preview_binding=signature,None
        packaged=Path(__file__).resolve().parent/"native"/_library_name()
        for path in ((Path(explicit).expanduser(),) if explicit else (packaged,)):
            if not path.is_file():continue
            try:
                lib=ctypes.CDLL(str(path));fn=lib.narwhal_pure_core_coil_preview
                fn.argtypes=[ctypes.POINTER(ctypes.c_double)]*3+[ctypes.c_double,ctypes.c_double,ctypes.c_double,ctypes.c_ubyte,ctypes.c_ubyte,ctypes.c_size_t,ctypes.POINTER(ctypes.c_double),ctypes.c_size_t,ctypes.POINTER(ctypes.c_uint64)];fn.restype=ctypes.c_int32
            except (AttributeError,OSError):continue
            _preview_binding=fn;return fn
        return None


def preview_points(start,end,radial,radius0,radius1,turns,reverse,flat,count):
    fn=_preview_binding_for_library()
    if fn is None:return None
    try:
        inputs=[array.array("d",map(float,p)) for p in (start,end,radial)];views=[(ctypes.c_double*3).from_buffer(p) for p in inputs];out=array.array("d",[0.0])*(3*count);ov=(ctypes.c_double*len(out)).from_buffer(out);used=ctypes.c_uint64()
        code=fn(*views,float(radius0),float(radius1),float(turns),int(bool(reverse)),int(bool(flat)),count,ov,len(out),ctypes.byref(used))
    except Exception:return None
    if code!=0 or int(used.value)!=3*count or any(not math.isfinite(v) for v in out):return None
    it=iter(out);return list(zip(it,it,it))


def plan(start, end, radial, radius0, radius1, turns, reverse, tolerance, flat=False):
    """Return packed plan; legacy parameter ValueError or required-native RuntimeError."""
    global _native_calls
    fn = _coil_binding()
    start, end, radial = tuple(start), tuple(end), tuple(radial)
    radius0, radius1 = float(radius0), float(radius1)
    turns, tolerance = float(turns), float(tolerance)
    values = start + end + radial + (radius0, radius1, turns, tolerance)
    if (len(start) != 3 or len(end) != 3 or len(radial) != 3
            or not all(math.isfinite(value) for value in values)
            or turns <= 0.0 or turns > MAX_TURNS or tolerance <= 0.0):
        raise ValueError("coil parameters must be finite; turns and tolerance must be positive")
    try:
        maximum_spans = max(1, math.ceil(turns * MAX_SPANS_PER_TURN))
        pole_capacity = 3 * (3 * maximum_spans + 1)
        knot_capacity = 3 * maximum_spans + 3
        inputs = [array.array("d", point) for point in (start, end, radial)]
        input_views = [(ctypes.c_double * 3).from_buffer(item) for item in inputs]
        poles = array.array("d", [0.0]) * pole_capacity
        knots = array.array("d", [0.0]) * knot_capacity
        pole_view = (ctypes.c_double * pole_capacity).from_buffer(poles)
        knot_view = (ctypes.c_double * knot_capacity).from_buffer(knots)
        pole_count = ctypes.c_uint64(0)
        knot_count = ctypes.c_uint64(0)
        span_count = ctypes.c_uint64(0)
        deviation = ctypes.c_double(0.0)
        code = fn(input_views[0], input_views[1], input_views[2],
                  radius0, radius1, turns, int(bool(reverse)), tolerance,
                  int(bool(flat)), pole_view, pole_capacity, knot_view, knot_capacity,
                  ctypes.byref(pole_count), ctypes.byref(knot_count),
                  ctypes.byref(span_count), ctypes.byref(deviation))
    except (ctypes.ArgumentError, OSError) as exc:
        raise RuntimeError("required coil native invocation failed") from exc
    if code == -2:
        raise ValueError("axis and radial direction must be non-zero")
    if code == -4:
        raise ValueError("requested coil tolerance was not achieved")
    npoles = int(pole_count.value)
    nknots = int(knot_count.value)
    nspans = int(span_count.value)
    achieved = float(deviation.value)
    if (code != 0 or npoles > pole_capacity or nknots > knot_capacity
            or npoles < 12 or npoles % 3
            or nknots != npoles // 3 + 2 or nspans < 1
            or npoles != 3 * (3 * nspans + 1)
            or not math.isfinite(achieved) or achieved < 0.0 or achieved > tolerance
            or any(not math.isfinite(value) for value in poles[:npoles])
            or any(not math.isfinite(value) for value in knots[:nknots])):
        raise RuntimeError("required coil native planner returned an invalid plan")
    used_knots = tuple(knots[:nknots])
    if (used_knots != tuple(sorted(used_knots))
            or used_knots[:3] != (0.0, 0.0, 0.0)
            or used_knots[-3:] != (1.0, 1.0, 1.0)):
        raise RuntimeError("required coil native planner returned an invalid plan")
    _native_calls += 1
    return tuple(poles[:npoles]), used_knots, nspans, achieved


def catenary_plan(start, end, axis_point, through, tolerance):
    """Required v2 plan; preserve named legacy errors, never return a fallback.

    OURS safety correction: malformed/nonfinite inputs, nonpositive tolerance,
    and nonfinite native results are refused instead of publishing Python's
    former NaN/inf poles. All valid numerical work belongs to Rust.
    """
    global _native_catenary_calls
    fn = _catenary_binding_for_library()
    inputs = [array.array("d", point) for point in (start, end, axis_point, through)]
    if any(len(item) != 3 for item in inputs):
        raise ValueError("catenary points must contain three coordinates")
    tolerance = float(tolerance)
    # Shape validation is host ABI marshalling; finite/domain validation and
    # the error reason live in Rust, including for direct non-Python callers.
    views = [(ctypes.c_double * 3).from_buffer(item) for item in inputs]
    pole_capacity, knot_capacity = 3 * (3 * 128 + 1), 3 * 128 + 3
    poles = array.array("d", [0.0]) * pole_capacity
    knots = array.array("d", [0.0]) * knot_capacity
    pole_view = (ctypes.c_double * pole_capacity).from_buffer(poles)
    knot_view = (ctypes.c_double * knot_capacity).from_buffer(knots)
    npoles = ctypes.c_uint64(0)
    nknots = ctypes.c_uint64(0)
    nspans = ctypes.c_uint64(0)
    deviation = ctypes.c_double(0.0)
    reason = ctypes.c_uint32(0)
    try:
        code = fn(*views, tolerance, pole_view, pole_capacity, knot_view, knot_capacity,
                  ctypes.byref(npoles), ctypes.byref(nknots), ctypes.byref(nspans),
                  ctypes.byref(deviation), ctypes.byref(reason))
    except (ctypes.ArgumentError, OSError) as exc:
        raise RuntimeError("required catenary native invocation failed") from exc
    errors = {
        1: "catenary parameters must be finite; tolerance must be positive",
        2: "direction must be non-zero",
        3: "the supported catenary needs equal-height endpoints",
        4: "ThroughPoint must be the positive midpoint sag on the catenary axis",
        5: "requested catenary tolerance was not achieved",
        6: "catenary arithmetic could not resolve a finite curve",
    }
    if code in (-2, -4) and reason.value in errors:
        if code != (-4 if reason.value == 5 else -2):
            raise RuntimeError("required catenary native planner returned an invalid reason")
        raise ValueError(errors[reason.value])
    npoles, nknots, nspans = int(npoles.value), int(nknots.value), int(nspans.value)
    achieved = float(deviation.value)
    if (code != 0 or reason.value != 0
            or npoles > pole_capacity or nknots > knot_capacity
            or npoles < 12 or npoles % 3 or not 8 <= nspans <= 128
            or nknots != npoles // 3 + 2 or npoles != 3 * (3 * nspans + 1)
            or not math.isfinite(achieved) or not 0.0 <= achieved <= tolerance
            or any(not math.isfinite(v) for v in poles[:npoles])
            or any(not math.isfinite(v) for v in knots[:nknots])):
        raise RuntimeError("required catenary native planner returned an invalid plan")
    used_knots = tuple(knots[:nknots])
    if (used_knots != tuple(sorted(used_knots))
            or used_knots[:3] != (0.0, 0.0, 0.0)
            or used_knots[-3:] != (1.0, 1.0, 1.0)):
        raise RuntimeError("required catenary native planner returned an invalid plan")
    _native_catenary_calls += 1
    return tuple(poles[:npoles]), used_knots, nspans, achieved


_CATENARY_MODE_IDS = {"Length": 1, "Parameter": 2, "Apex": 3}


def catenary_mode_plan(mode, start, end, axis_point, value, tolerance):
    """Required native v1 planner for Length, Parameter, and Apex catenary modes.

    OURS: all nonlinear solving and curve sampling live in Rust pure_core with
    no Python solver fallback. Returns (poles, knots, spans, deviation, apex,
    parameter, arc_length).
    """
    global _native_catenary_calls
    fn = _catenary_mode_binding_for_library()
    mode_id = _CATENARY_MODE_IDS.get(mode)
    if mode_id is None:
        raise ValueError(f"unsupported catenary mode: {mode}")
    inputs = [array.array("d", point) for point in (start, end, axis_point)]
    if any(len(item) != 3 for item in inputs):
        raise ValueError("catenary points must contain three coordinates")
    views = [(ctypes.c_double * 3).from_buffer(item) for item in inputs]
    if mode == "Apex":
        apex_arr = array.array("d", value)
        if len(apex_arr) != 3:
            raise ValueError("catenary apex point must contain three coordinates")
        apex_view = (ctypes.c_double * 3).from_buffer(apex_arr)
        scalar_value = 0.0
    else:
        apex_arr = None
        apex_view = ctypes.POINTER(ctypes.c_double)()
        scalar_value = float(value)
    tolerance = float(tolerance)
    pole_capacity, knot_capacity = 3 * (3 * 128 + 1), 3 * 128 + 3
    poles = array.array("d", [0.0]) * pole_capacity
    knots = array.array("d", [0.0]) * knot_capacity
    out_apex = array.array("d", [0.0, 0.0, 0.0])
    pole_view = (ctypes.c_double * pole_capacity).from_buffer(poles)
    knot_view = (ctypes.c_double * knot_capacity).from_buffer(knots)
    out_apex_view = (ctypes.c_double * 3).from_buffer(out_apex)
    npoles = ctypes.c_uint64(0)
    nknots = ctypes.c_uint64(0)
    nspans = ctypes.c_uint64(0)
    deviation = ctypes.c_double(0.0)
    parameter = ctypes.c_double(0.0)
    arc_length = ctypes.c_double(0.0)
    reason = ctypes.c_uint32(0)
    try:
        code = fn(
            mode_id, views[0], views[1], views[2], scalar_value, apex_view,
            tolerance, pole_view, pole_capacity, knot_view, knot_capacity,
            ctypes.byref(npoles), ctypes.byref(nknots), ctypes.byref(nspans),
            ctypes.byref(deviation), out_apex_view, ctypes.byref(parameter),
            ctypes.byref(arc_length), ctypes.byref(reason),
        )
    except (ctypes.ArgumentError, OSError) as exc:
        raise RuntimeError("required catenary mode native invocation failed") from exc
    errors = {
        1: "catenary parameters must be finite; tolerance must be positive",
        2: "direction must be non-zero",
        3: "catenary endpoints must have a non-zero horizontal span perpendicular to the axis",
        4: "unsupported catenary mode",
        5: "catenary length must be greater than the chord length between endpoints",
        6: "catenary parameter must be positive",
        7: "catenary apex must lie strictly below both endpoints along the catenary axis",
        8: "requested catenary tolerance was not achieved",
        9: "catenary arithmetic could not resolve a finite curve",
    }
    if code in (-2, -4) and reason.value in errors:
        if code != (-4 if reason.value == 8 else -2):
            raise RuntimeError("required catenary mode native planner returned an invalid reason")
        raise ValueError(errors[reason.value])
    npoles, nknots, nspans = int(npoles.value), int(nknots.value), int(nspans.value)
    achieved = float(deviation.value)
    solved_param = float(parameter.value)
    solved_len = float(arc_length.value)
    apex_tuple = (float(out_apex[0]), float(out_apex[1]), float(out_apex[2]))
    if (code != 0 or reason.value != 0
            or npoles > pole_capacity or nknots > knot_capacity
            or npoles < 12 or npoles % 3 or not 8 <= nspans <= 128
            or nknots != npoles // 3 + 2 or npoles != 3 * (3 * nspans + 1)
            or not math.isfinite(achieved) or not 0.0 <= achieved <= tolerance
            or not math.isfinite(solved_param) or solved_param <= 0.0
            or not math.isfinite(solved_len) or solved_len <= 0.0
            or any(not math.isfinite(v) for v in apex_tuple)
            or any(not math.isfinite(v) for v in poles[:npoles])
            or any(not math.isfinite(v) for v in knots[:nknots])):
        raise RuntimeError("required catenary mode native planner returned an invalid plan")
    used_knots = tuple(knots[:nknots])
    if (used_knots != tuple(sorted(used_knots))
            or used_knots[:3] != (0.0, 0.0, 0.0)
            or used_knots[-3:] != (1.0, 1.0, 1.0)):
        raise RuntimeError("required catenary mode native planner returned an invalid plan")
    _native_catenary_calls += 1
    return (tuple(poles[:npoles]), used_knots, nspans, achieved,
            apex_tuple, solved_param, solved_len)


def _around_binding_for_library():
    global _around_signature, _around_binding
    explicit = os.environ.get(_ENV)
    signature = explicit or "<packaged>"
    if _around_signature == signature and _around_binding is not None:
        return _around_binding
    with _lock:
        if _around_signature == signature and _around_binding is not None:
            return _around_binding
        packaged = Path(__file__).resolve().parent / "native" / _library_name()
        candidates = (Path(explicit).expanduser(),) if explicit else (packaged,)
        for path in candidates:
            if not path.is_file():
                continue
            try:
                library = ctypes.CDLL(str(path))
                version = library.narwhal_pure_core_abi_version
                version.argtypes = []
                version.restype = ctypes.c_uint32
                if version() != _ABI:
                    continue
                fn = library.narwhal_pure_core_coil_around_curve_plan
                fn.argtypes = [
                    ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.c_size_t,
                    ctypes.c_ubyte,
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.c_double, ctypes.c_double, ctypes.c_double,
                    ctypes.c_ubyte, ctypes.c_ubyte, ctypes.c_double,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_double), ctypes.c_size_t,
                    ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_uint64),
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_double),
                    ctypes.POINTER(ctypes.c_uint32),
                ]
                fn.restype = ctypes.c_int32
            except (AttributeError, OSError):
                continue
            _around_signature, _around_binding = signature, fn
            return fn
        # Do not cache failed loads so rebuilding/staging the library recovers on the next call.
        raise RuntimeError("required around-curve coil native library is missing or incompatible; rebuild pure_core or set NARWHAL_PURE_CORE")


def plan_around_curve(spine_order, spine_knots, spine_cvs, spine_rational, radial,
                      radius0, radius1, turns_or_pitch, use_pitch, reverse, tolerance):
    """Required native planner for rotation-minimizing AroundCurve Helix/Spiral.

    OURS: Exact NURBS spine arc-length parameterization, adaptive rotation-minimizing
    (Bishop / double-reflection) moving frame, and tolerance-qualified cubic NURBS
    fitting all execute in Rust `native/pure_core/src/coil.rs` with zero Python math
    fallback. Returns `(poles, knots, spans, deviation, spine_length, turns)`.
    """
    global _native_around_calls
    fn = _around_binding_for_library()
    order = int(spine_order)
    knots_arr = (spine_knots if isinstance(spine_knots, array.array) and spine_knots.typecode == "d"
                 else array.array("d", (float(v) for v in spine_knots)))
    cvs_arr = (spine_cvs if isinstance(spine_cvs, array.array) and spine_cvs.typecode == "d"
               else array.array("d", (float(v) for v in spine_cvs)))
    radial = tuple(float(c) for c in radial)
    if len(radial) != 3 or len(cvs_arr) % 4 != 0 or len(cvs_arr) < 8 or not knots_arr:
        raise ValueError("around-curve spine requires a valid openNURBS record and 3D radial direction")
    cv_count = len(cvs_arr) // 4
    knot_count = len(knots_arr)
    radius0, radius1 = float(radius0), float(radius1)
    turns_or_pitch = float(turns_or_pitch)
    tolerance = float(tolerance)
    sk_view = (ctypes.c_double * knot_count).from_buffer(knots_arr)
    scv_view = (ctypes.c_double * len(cvs_arr)).from_buffer(cvs_arr)
    radial_arr = array.array("d", radial)
    rad_view = (ctypes.c_double * 3).from_buffer(radial_arr)
    if not use_pitch and math.isfinite(turns_or_pitch) and 0.0 < turns_or_pitch <= MAX_TURNS:
        maximum_spans = max(16, math.ceil(turns_or_pitch * MAX_SPANS_PER_TURN))
    else:
        maximum_spans = 1024
    pole_capacity = 3 * (3 * maximum_spans + 1)
    knot_capacity = 3 * maximum_spans + 3

    def _invoke(p_cap, k_cap):
        poles_buf = array.array("d", [0.0]) * p_cap
        knots_buf = array.array("d", [0.0]) * k_cap
        pole_view = (ctypes.c_double * p_cap).from_buffer(poles_buf)
        knot_view = (ctypes.c_double * k_cap).from_buffer(knots_buf)
        p_count = ctypes.c_uint64(0)
        k_count = ctypes.c_uint64(0)
        s_count = ctypes.c_uint64(0)
        dev = ctypes.c_double(0.0)
        s_len = ctypes.c_double(0.0)
        out_t = ctypes.c_double(0.0)
        rsn = ctypes.c_uint32(0)
        try:
            rc = fn(
                order, sk_view, knot_count, scv_view, cv_count, int(bool(spine_rational)),
                rad_view, radius0, radius1, turns_or_pitch, int(bool(use_pitch)),
                int(bool(reverse)), tolerance,
                pole_view, p_cap, knot_view, k_cap,
                ctypes.byref(p_count), ctypes.byref(k_count), ctypes.byref(s_count),
                ctypes.byref(dev), ctypes.byref(s_len), ctypes.byref(out_t),
                ctypes.byref(rsn),
            )
        except (ctypes.ArgumentError, OSError) as exc:
            raise RuntimeError("required around-curve coil native invocation failed") from exc
        return rc, poles_buf, knots_buf, p_count, k_count, s_count, dev, s_len, out_t, rsn

    code, poles, knots, pole_count, knot_count_out, span_count, deviation, spine_len, out_turns, reason = (
        _invoke(pole_capacity, knot_capacity)
    )
    if code == -3 and int(pole_count.value) > 0 and int(knot_count_out.value) > 0:
        pole_capacity = int(pole_count.value)
        knot_capacity = int(knot_count_out.value)
        code, poles, knots, pole_count, knot_count_out, span_count, deviation, spine_len, out_turns, reason = (
            _invoke(pole_capacity, knot_capacity)
        )
    errors = {
        1: "around-curve coil parameters must be finite; radii, turns and tolerance must be positive",
        2: "spine curve is degenerate or has zero length",
        3: "spine start tangent and radial direction must not be parallel",
        4: "requested coil tolerance was not achieved",
        5: "around-curve coil arithmetic could not resolve a finite curve",
    }
    if code in (-2, -4) and reason.value in errors:
        if code != (-4 if reason.value == 4 else -2):
            raise RuntimeError("required around-curve coil native planner returned an invalid reason")
        raise ValueError(errors[reason.value])
    npoles = int(pole_count.value)
    nknots = int(knot_count_out.value)
    nspans = int(span_count.value)
    achieved = float(deviation.value)
    resolved_len = float(spine_len.value)
    resolved_turns = float(out_turns.value)
    if (code != 0 or reason.value != 0
            or npoles > pole_capacity or nknots > knot_capacity
            or npoles < 12 or npoles % 3
            or nknots != npoles // 3 + 2 or nspans < 1
            or npoles != 3 * (3 * nspans + 1)
            or not math.isfinite(achieved) or not 0.0 <= achieved <= tolerance
            or not math.isfinite(resolved_len) or resolved_len <= 0.0
            or not math.isfinite(resolved_turns) or resolved_turns <= 0.0
            or any(not math.isfinite(value) for value in poles[:npoles])
            or any(not math.isfinite(value) for value in knots[:nknots])):
        raise RuntimeError("required around-curve coil native planner returned an invalid plan")
    used_knots = tuple(knots[:nknots])
    if (used_knots != tuple(sorted(used_knots))
            or used_knots[:3] != (0.0, 0.0, 0.0)
            or used_knots[-3:] != (1.0, 1.0, 1.0)):
        raise RuntimeError("required around-curve coil native planner returned an invalid plan")
    _native_around_calls += 1
    return tuple(poles[:npoles]), used_knots, nspans, achieved, resolved_len, resolved_turns


def plan_curve(planned):
    """The rhino3dm curve for one coil or catenary plan (host objects cannot be made in Rust)."""
    from types import SimpleNamespace
    from . import nurbs_data
    poles, knots = planned[:2]
    cvs = array.array("d")
    for i in range(0, len(poles), 3):
        cvs.extend((*poles[i:i + 3], 1.0))
    curve = nurbs_data.from_output(SimpleNamespace(
        cvs=cvs, knots=knots, rational=False, degree=3, kind=0))
    if not curve.IsValid:
        raise ValueError("coil NURBS construction failed")
    return curve


def _reset_for_tests():
    global _signature, _binding, _catenary_signature, _catenary_binding
    global _catenary_mode_signature, _catenary_mode_binding
    global _preview_signature, _preview_binding
    global _around_signature, _around_binding
    global _native_calls, _native_catenary_calls, _native_around_calls
    with _lock:
        _signature = None
        _binding = None
        _catenary_signature = None
        _catenary_binding = None
        _catenary_mode_signature = None
        _catenary_mode_binding = None
        _preview_signature = None
        _preview_binding = None
        _around_signature = None
        _around_binding = None
        _native_calls = 0
        _native_catenary_calls = 0
        _native_around_calls = 0
