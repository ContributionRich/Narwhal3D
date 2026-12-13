"""Required Rust Tween planning; Python owns ctypes and SDK buffer shapes only."""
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
            "libnarwhal_pure_core.dylib" if sys.platform == "darwin" else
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
            signatures = {
                "plan": ([dp, dp, C.c_size_t, C.c_size_t, C.c_uint32, C.c_uint32,
                          dp, C.c_size_t, up], "tween_plan_v1"),
                "knots": ([dp, dp, C.c_size_t], "tween_knots_v1"),
                "lengths": ([C.c_double, C.c_size_t, dp, C.c_size_t, up], "tween_lengths_v1"),
            }
            functions = {}
            for key_name, (args, symbol) in signatures.items():
                fn = getattr(lib, "narwhal_pure_core_" + symbol)
                fn.argtypes, fn.restype = args, C.c_int32
                functions[key_name] = fn
            functions["library"] = lib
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


def sample_lengths(total, sample_number):
    binding = _binding()
    if not 2 <= sample_number <= 9999:
        raise ValueError("Number must be >=1 and SampleNumber must be 2..9999")
    return _invoke(binding["lengths"], (total, sample_number), sample_number)


def _refit_fn(binding):
    fn = binding.get("refit")
    if fn is not None:
        return fn
    try:
        dp, sp = C.POINTER(C.c_double), C.POINTER(C.c_size_t)
        fn = binding["library"].narwhal_pure_core_tween_refit_v1
        fn.argtypes = [dp, dp, C.c_size_t, C.c_size_t, C.c_size_t, C.c_double, C.c_uint8,
                       dp, C.c_size_t, dp, C.c_size_t, sp, sp]
        fn.restype = C.c_int32
    except (AttributeError, KeyError, OSError) as exc:
        raise NativeTweenError(f"required Tween refit native export missing or stale: {exc}") from exc
    binding["refit"] = fn
    return fn


def refit(first, second, number, *, degree=3, tolerance=0.01, closed=False):
    """Single Rust entry point: tween sample points and refit within tolerance."""
    global _native_calls
    binding = _binding()
    fn = _refit_fn(binding)
    number, degree = int(number), int(degree)
    tolerance = float(tolerance)
    n = len(first)
    if not n or len(second) != n or number < 1 or degree < 1 or not math.isfinite(tolerance) or tolerance <= 0.0:
        raise ValueError("invalid Tween refit inputs")
    n_min = max(degree, 3) if closed else degree + 1
    max_cv = min(256, max(n_min, n // 2)) + (degree if closed else 0)
    ctrl_cap = number * max_cv * 3
    knot_cap = max_cv + degree - 1
    if ctrl_cap > _MAX_VALUES:
        raise ValueError("Tween output value limit exceeded (50000000)")
    try:
        if any(len(p) != 3 for p in first) or any(len(p) != 3 for p in second):
            raise ValueError("invalid Tween point width")
        a = array.array("d", (v for p in first for v in p))
        b = array.array("d", (v for p in second for v in p))
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"invalid Tween refit input: {exc}") from exc
    out_c = array.array("d", [0.0]) * ctrl_cap
    out_k = array.array("d", [0.0]) * knot_cap
    cv_count = C.c_size_t(0xffffffffffffffff)
    knot_count = C.c_size_t(0xffffffffffffffff)
    try:
        rc = fn(_view(a), _view(b), n, number, degree, tolerance, int(bool(closed)),
                _view(out_c), ctrl_cap, _view(out_k), knot_cap,
                C.byref(cv_count), C.byref(knot_count))
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeTweenError(f"Tween refit native ABI call failed: {exc}") from exc
    if rc != 0:
        if cv_count.value != 0xffffffffffffffff or knot_count.value != 0xffffffffffffffff:
            raise NativeTweenError("Tween refit native error changed output counts")
        _error(rc)
    cv_n, knot_n = cv_count.value, knot_count.value
    used_c = number * cv_n * 3
    if (cv_n < degree + 1 or knot_n != cv_n + degree - 1
            or used_c > ctrl_cap or knot_n > knot_cap
            or any(not math.isfinite(x) for x in out_c[:used_c])
            or any(not math.isfinite(x) for x in out_k[:knot_n])):
        raise NativeTweenError("Tween refit native returned malformed output")
    _native_calls += 1
    pts = iter(zip(*[iter(out_c[:used_c])] * 3))
    return [[next(pts) for _ in range(cv_n)] for _ in range(number)], list(out_k[:knot_n])


def _refit_nurbs_fn(binding):
    fn = binding.get("refit_nurbs")
    if fn is not None:
        return fn
    try:
        dp, sp, u8 = C.POINTER(C.c_double), C.POINTER(C.c_size_t), C.c_uint8
        st = C.c_size_t
        fn = binding["library"].narwhal_pure_core_tween_refit_nurbs_v1
        fn.argtypes = [
            st, u8, dp, st, dp, st,
            st, u8, dp, st, dp, st,
            st, st, C.c_double, u8, st,
            dp, st, dp, st,
            dp, st, dp, st, sp, sp,
        ]
        fn.restype = C.c_int32
    except (AttributeError, KeyError, OSError) as exc:
        raise NativeTweenError(
            f"required Tween refit_nurbs native export missing or stale: {exc}"
        ) from exc
    binding["refit_nurbs"] = fn
    return fn


def _as_double_array(values):
    if isinstance(values, array.array) and values.typecode == "d":
        return values
    return array.array("d", values)


def refit_nurbs(
    a_data,
    b_data,
    number,
    *,
    degree=3,
    tolerance=0.01,
    closed=False,
    initial_samples=200,
    candidate=None,
):
    """Adaptively qualify and refit tween curves against exact source NURBS data."""
    global _native_calls
    binding = _binding()
    fn = _refit_nurbs_fn(binding)
    number = int(number)
    degree = int(degree)
    initial_samples = int(initial_samples)
    tolerance = float(tolerance)
    order_a, rat_a, knots_a, cvs_a = a_data
    order_b, rat_b, knots_b, cvs_b = b_data
    order_a, order_b = int(order_a), int(order_b)
    if (
        number < 1
        or degree < 1
        or initial_samples < 2
        or not math.isfinite(tolerance)
        or tolerance <= 0.0
    ):
        raise ValueError("invalid Tween refit inputs")
    try:
        ka = _as_double_array(knots_a)
        ca = _as_double_array(cvs_a)
        kb = _as_double_array(knots_b)
        cb = _as_double_array(cvs_b)
    except (TypeError, ValueError, OverflowError) as exc:
        raise ValueError(f"invalid Tween refit NURBS input: {exc}") from exc
    if not ka or not kb or not ca or not cb or len(ca) % 4 != 0 or len(cb) % 4 != 0:
        raise ValueError("invalid Tween refit NURBS geometry")

    if candidate is not None:
        cand_rows, cand_k = candidate
        if len(cand_rows) != number or not cand_rows or not cand_rows[0]:
            raise ValueError("invalid Tween refit candidate")
        cand_cv_n = len(cand_rows[0])
        if any(len(row) != cand_cv_n for row in cand_rows):
            raise ValueError("invalid Tween refit candidate")
        cand_ctrl_arr = array.array("d", (v for row in cand_rows for p in row for v in p))
        cand_knot_arr = array.array("d", cand_k)
        cand_ctrl_ptr = _view(cand_ctrl_arr)
        cand_knot_ptr = _view(cand_knot_arr)
        cand_knot_n = len(cand_knot_arr)
    else:
        cand_ctrl_arr = cand_knot_arr = None
        cand_ctrl_ptr = C.POINTER(C.c_double)()
        cand_knot_ptr = C.POINTER(C.c_double)()
        cand_cv_n = 0
        cand_knot_n = 0

    max_cv = 256 + (degree if closed else 0)
    ctrl_cap = number * max_cv * 3
    knot_cap = max_cv + degree - 1
    if ctrl_cap > _MAX_VALUES:
        raise ValueError("Tween output value limit exceeded (50000000)")
    out_c = array.array("d", [0.0]) * ctrl_cap
    out_k = array.array("d", [0.0]) * knot_cap
    cv_count = C.c_size_t(0xffffffffffffffff)
    knot_count = C.c_size_t(0xffffffffffffffff)
    try:
        rc = fn(
            order_a, int(bool(rat_a)), _view(ka), len(ka), _view(ca), len(ca) // 4,
            order_b, int(bool(rat_b)), _view(kb), len(kb), _view(cb), len(cb) // 4,
            number, degree, tolerance, int(bool(closed)), initial_samples,
            cand_ctrl_ptr, cand_cv_n, cand_knot_ptr, cand_knot_n,
            _view(out_c), ctrl_cap, _view(out_k), knot_cap,
            C.byref(cv_count), C.byref(knot_count),
        )
    except (C.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeTweenError(f"Tween refit_nurbs native ABI call failed: {exc}") from exc
    if rc != 0:
        if cv_count.value != 0xffffffffffffffff or knot_count.value != 0xffffffffffffffff:
            raise NativeTweenError("Tween refit_nurbs native error changed output counts")
        _error(rc)
    cv_n, knot_n = cv_count.value, knot_count.value
    used_c = number * cv_n * 3
    if (
        cv_n < degree + 1
        or knot_n != cv_n + degree - 1
        or used_c > ctrl_cap
        or knot_n > knot_cap
        or any(not math.isfinite(x) for x in out_c[:used_c])
        or any(not math.isfinite(x) for x in out_k[:knot_n])
    ):
        raise NativeTweenError("Tween refit_nurbs native returned malformed output")
    _native_calls += 1
    pts = iter(zip(*[iter(out_c[:used_c])] * 3))
    return [[next(pts) for _ in range(cv_n)] for _ in range(number)], list(out_k[:knot_n])


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
