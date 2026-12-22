"""Required Rust Tween planning; Python owns ctypes and rhino3dm objects only."""
from __future__ import annotations
import array
import ctypes as C
import math
import os
from pathlib import Path
import sys
import threading

_lock = threading.Lock()
_cache = None
_native_calls = 0
_MAX_VALUES = 50_000_000


class NativeTweenError(RuntimeError):
    """Required native support missing/stale or violating the protocol."""


def _binding():
    global _cache
    explicit = os.environ.get("NARWHAL_PURE_CORE")
    key = explicit or "<packaged>"
    if _cache is not None and _cache[0] == key:
        return _cache[1]
    name = ("narwhal_pure_core.dll" if sys.platform == "win32" else
            "libnarwhal_pure_core.so")
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / name
    with _lock:
        if _cache is not None and _cache[0] == key:
            return _cache[1]
        try:
            lib = C.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], C.c_uint32
            if version() != 1:
                raise NativeTweenError("required Tween native ABI version mismatch")
            dp, up = C.POINTER(C.c_double), C.POINTER(C.c_uint64)
            st, sp, u8, f64 = C.c_size_t, C.POINTER(C.c_size_t), C.c_uint8, C.c_double
            curves = [st, u8, dp, st, dp, st] * 2
            signatures = {
                "plan": ([dp, dp, C.c_size_t, C.c_size_t, C.c_uint32, C.c_uint32,
                          dp, C.c_size_t, up], "tween_plan_v1"),
                "knots": ([dp, dp, C.c_size_t], "tween_knots_v1"),
                "samples": (curves + [st, st, f64, dp, st, up], "tween_samples_v1"),
                "refit": (curves + [st, st, f64, u8, st, f64, dp, st, dp, st, sp, sp],
                          "tween_refit_nurbs_v2"),
            }
            functions = {}
            for key_name, (args, symbol) in signatures.items():
                fn = getattr(lib, "narwhal_pure_core_" + symbol)
                fn.argtypes, fn.restype = args, C.c_int32
                functions[key_name] = fn
            lib.narwhal_pure_core_tween_lengths_v1  # required by startup admission
        except (AttributeError, OSError) as exc:
            raise NativeTweenError(f"required Tween native library missing or stale: {path}: {exc}") from exc
        _cache = key, functions
        return functions


def require_support():
    """Startup admission: require all owned Tween v1 exports and core ABI 1."""
    _binding()
    return True


def _error(rc):
    messages = {
        -2: "invalid Tween input",
        -10: "a control point has zero weight",
        -11: "interpolated control point is invalid",
        -12: "Tween source contains nonfinite or unrepresentable coordinates",
        -13: "Tween output value limit exceeded (50000000)",
        -20: "ControlPoint matching requires matching knot vectors",
        -21: "Refit could not converge within document tolerance",
        -4: "Refit curve fit is singular",
        -23: "Number must be >=1 and SampleNumber must be 2..9999",
        -24: "Number must be >= 1, SampleNumber must be 2..9999, and tolerance must be > 0",
    }
    if rc in messages:
        raise ValueError(messages[rc])
    raise NativeTweenError(f"Tween native protocol failure ({rc})")


def _view(values):
    return (C.c_double * len(values)).from_buffer(values)


def _invoke(fn, args, total):
    global _native_calls
    out = array.array("d", [0.0]) * total
    used = C.c_uint64(0xffffffffffffffff)
    try:
        rc = fn(*args, _view(out), total, C.byref(used))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeTweenError(f"Tween native ABI call failed: {exc}") from exc
    if rc != 0:
        if used.value != 0xffffffffffffffff:
            raise NativeTweenError("Tween native error changed output count")
        _error(rc)
    if used.value != total or any(not math.isfinite(x) for x in out):
        raise NativeTweenError("Tween native returned malformed output/count")
    _native_calls += 1
    return out


def interpolate(first, second, number, *, mode=1, flags=0):
    """Mode 0 raw homogeneous controls, 1 Euclidean controls, 2 sample points."""
    binding = _binding()
    width = 3 if mode == 2 else 4
    number = int(number)
    n = len(first)
    if not n or len(second) != n or number < 1 or mode not in (0, 1, 2):
        raise ValueError("invalid Tween input shapes or count")
    total = width * n * number
    if total > _MAX_VALUES:
        raise ValueError("Tween output value limit exceeded (50000000)")
    try:
        if any(len(p) != width for p in first) or any(len(p) != width for p in second):
            raise ValueError("invalid Tween point width")
        a = array.array("d", (v for p in first for v in p))
        b = array.array("d", (v for p in second for v in p))
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"invalid Tween input: {exc}") from exc
    out = _invoke(binding["plan"], (_view(a), _view(b), n, number, mode, flags), total)
    points = iter(zip(*[iter(out)] * width))
    return [[next(points) for _ in range(n)] for _ in range(number)]


def matching_knots(first, second):
    binding = _binding()
    if not first or len(first) != len(second):
        raise ValueError("ControlPoint matching requires equal degree and control-point structure")
    a, b = array.array("d", first), array.array("d", second)
    try:
        rc = binding["knots"](_view(a), _view(b), len(a))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeTweenError(f"Tween native knot ABI call failed: {exc}") from exc
    if rc:
        _error(rc)


def _curve_args(data):
    """The ctypes arguments of one `nurbs_data.arrays` curve."""
    order, rational, knots, cvs = data
    knots, cvs = array.array("d", knots), array.array("d", cvs)
    if not knots or not cvs or len(cvs) % 4:
        raise ValueError("invalid Tween curve")
    return int(order), int(bool(rational)), _view(knots), len(knots), _view(cvs), len(cvs) // 4


def _length_tolerance():
    from . import units
    return float(units.document_tolerance())


def samples(a_data, b_data, number, sample_number):
    """Rows of points blended between equal-arc-length samples of two curves."""
    binding, number = _binding(), max(int(number), 0)
    total = 3 * sample_number * number
    if total > _MAX_VALUES:
        raise ValueError("Tween output value limit exceeded (50000000)")
    out = _invoke(binding["samples"], (*_curve_args(a_data), *_curve_args(b_data), number,
                                       max(sample_number, 0), _length_tolerance()), max(total, 0))
    points = iter(zip(*[iter(out)] * 3))
    return [[next(points) for _ in range(sample_number)] for _ in range(number)]


def refit_nurbs(a_data, b_data, number, *, degree=3, tolerance=0.01, closed=False, samples=200):
    """Control points and knots refitted to the tweens of two curves within tolerance."""
    global _native_calls
    binding, number = _binding(), max(int(number), 0)
    max_cv = 256 + (degree if closed else 0)
    ctrl_cap, knot_cap = number * max_cv * 3, max_cv + degree - 1
    if ctrl_cap > _MAX_VALUES:
        raise ValueError("Tween output value limit exceeded (50000000)")
    out_c, out_k = array.array("d", [0.0]) * ctrl_cap, array.array("d", [0.0]) * knot_cap
    unset = C.c_size_t(-1).value
    cv_count, knot_count = C.c_size_t(unset), C.c_size_t(unset)
    args = (*_curve_args(a_data), *_curve_args(b_data), number, degree, float(tolerance),
            int(bool(closed)), max(int(samples), 0), _length_tolerance())
    try:
        rc = binding["refit"](*args, _view(out_c), ctrl_cap, _view(out_k), knot_cap,
                              C.byref(cv_count), C.byref(knot_count))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeTweenError(f"Tween refit native ABI call failed: {exc}") from exc
    cv_n, knot_n = cv_count.value, knot_count.value
    if rc != 0:
        if cv_n != unset or knot_n != unset:
            raise NativeTweenError("Tween refit native error changed output counts")
        _error(rc)
    if (not degree < cv_n <= max_cv or knot_n != cv_n + degree - 1
            or not all(map(math.isfinite, out_c[:number * cv_n * 3]))
            or not all(map(math.isfinite, out_k[:knot_n]))):
        raise NativeTweenError("Tween refit native returned malformed output")
    _native_calls += 1
    pts = iter(zip(*[iter(out_c)] * 3))
    return [[next(pts) for _ in range(cv_n)] for _ in range(number)], out_k[:knot_n].tolist()


def _curves(rows, degree, rational, knots):
    from types import SimpleNamespace
    from . import nurbs_data
    curves = [nurbs_data.from_output(SimpleNamespace(
        cvs=[v for p in row for v in p], degree=degree, rational=rational, knots=knots,
        kind=0)) for row in rows]
    if not all(curve.IsValid for curve in curves):
        raise ValueError("tween construction produced an invalid curve")
    return curves


def tween_curves(first, second, number=1, *, method="None", flip=False, sample_number=100,
                 tolerance=0.01):
    """The rhino3dm tweens of two curves for a TweenCurves MatchMethod.

    Python owns the SDK conversions and curve objects; Rust owns the sampling, blending,
    refit and refusals."""
    import rhino3dm as r3
    from . import interpolate as interpolation, nurbs_data

    a, b = first.ToNurbsCurve(), second.ToNurbsCurve()
    if method == "None":
        a.Domain = r3.Interval(0.0, 1.0)
    if flip:
        b.Reverse()
    if method == "None":
        b.Domain = r3.Interval(0.0, 1.0)
    a_data, b_data = nurbs_data.arrays(a), nurbs_data.arrays(b)
    if method == "SamplePoints":
        return [interpolation.interpolate_curve(points, degree=3, style="Chord")
                for points in samples(a_data, b_data, number, sample_number)]
    if method == "Refit":
        rows, knots = refit_nurbs(a_data, b_data, number, tolerance=tolerance,
                                  closed=a.IsClosed and b.IsClosed, samples=sample_number)
        return _curves([[(*p, 1.0) for p in row] for row in rows], 3, False, knots)
    if int(number) < 1:
        raise ValueError("Number must be at least 1")
    (order_a, rational_a, knots_a, cvs_a), (order_b, rational_b, knots_b, cvs_b) = a_data, b_data
    if order_a != order_b or len(cvs_a) != len(cvs_b):
        raise ValueError("ControlPoint matching requires equal degree and control-point structure")
    matching_knots(knots_a, knots_b)
    rows = interpolate(*([tuple(cvs[i:i + 4]) for i in range(0, len(cvs), 4)]
                         for cvs in (cvs_a, cvs_b)),
                       number, mode=0, flags=int(rational_a) | int(rational_b) << 1)
    return _curves(rows, order_a - 1, rational_a or rational_b, knots_a)


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
