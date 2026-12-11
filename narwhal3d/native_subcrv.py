"""Required Rust-backed ``SubCrv`` adapter (``native/pure_core/src/subcrv.rs``)."""
from __future__ import annotations

import array, base64, ctypes, math, os, sys, threading
from pathlib import Path

_ABI_VERSION = 1
_SUBCRV_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"

MODE_SHORTEST, MODE_DIRECT, MODE_WRAP, MODE_SIDE_PARAM = 0, 1, 2, 3
_OK, _ERR_SHORT, _ERR_NOT_RECOGNISED = 0, 1, 2
_SENTINEL_F64, _SENTINEL_U8, _SENTINEL_LEN = -9.87654321e200, 0xAA, 0xDEAD_BEEF

_D, _U8, _U32, _SZ, _I32 = ctypes.c_double, ctypes.c_ubyte, ctypes.c_uint32, ctypes.c_size_t, ctypes.c_int32
_DP, _U8P, _SIZEP = ctypes.POINTER(_D), ctypes.POINTER(_U8), ctypes.POINTER(_SZ)
_ERR_MSGS = {
    2: "SubCrv: unsupported curve record",
    -2: "SubCrv: invalid domain, epsilon, or parameter",
    -3: "SubCrv: parameter outside curve domain",
    -4: "SubCrv: start and end points coincide",
    -5: "SubCrv: invalid wrap mode or side parameter",
}
_SIGNATURES = (
    ("narwhal_pure_core_subcrv_plan", [_D, _D, _D, _D, _D, _U8, _U32, _D, _U8, _D, _D, _DP, _SZ, _SIZEP, _U8P]),
    ("narwhal_pure_core_subcrv_plan_record_v1", [_U8P, _SZ, _D, _D, _D, _U8, _U32, _D, _DP, _SZ, _SIZEP, _U8P]),
    ("narwhal_pure_core_subcrv_plan_record_points_v1", [_U8P, _SZ, _SZ, _DP, _DP, _D, _U8, _U32, _D, _DP, _SZ, _SIZEP, _U8P]),
    ("narwhal_pure_core_subcrv_sample_record_v1", [_U8P, _SZ, _D, _D, _SZ, _D, _U8, _U32, _D, _DP, _SZ, _SIZEP]),
)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeSubCrvError(RuntimeError):
    """Required native SubCrv library is missing, stale, or failed ABI checks."""


class SubCrvInputError(ValueError):
    """Invalid or refused SubCrv parameter interval or mode."""


def _library_name():
    return "narwhal_pure_core.dll" if sys.platform == "win32" else "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit == "":
        raise NativeSubCrvError("NARWHAL_PURE_CORE is empty; refusing packaged fallback")
    return ("packaged", None) if explicit is None else ("env", explicit)


def _bindings():
    global _cache
    sig = _signature_from_env()
    if _cache is not None and _cache[0] == sig:
        return _cache[1]
    path = Path(sig[1]).expanduser() if sig[0] == "env" else Path(__file__).resolve().parent / "native" / _library_name()
    with _lock:
        if _cache is not None and _cache[0] == sig:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            for attr, want in (("narwhal_pure_core_abi_version", _ABI_VERSION),
                               ("narwhal_pure_core_subcrv_abi_version", _SUBCRV_ABI_VERSION)):
                ver = getattr(lib, attr)
                ver.argtypes, ver.restype = [], _U32
                if ver() != want:
                    raise NativeSubCrvError(f"SubCrv native ABI mismatch ({attr}): {path}")
            fns = []
            for name, argtypes in _SIGNATURES:
                fn = getattr(lib, name)
                fn.argtypes, fn.restype = argtypes, _I32
                fns.append(fn)
        except (AttributeError, OSError) as exc:
            raise NativeSubCrvError(f"required SubCrv native library missing or stale: {path}: {exc}") from exc
        fns = tuple(fns)
        _cache = (sig, fns, lib)
        return fns


def available():
    try:
        _bindings()
        return True
    except NativeSubCrvError:
        return False


def _f64(value, label):
    if isinstance(value, bool):
        raise SubCrvInputError(f"SubCrv: {label} must be a number")
    try:
        return float(value)
    except (TypeError, ValueError) as exc:
        raise SubCrvInputError(f"SubCrv: invalid {label}: {value!r}") from exc


def _pt3(value, label):
    try:
        xyz = (value.X, value.Y, value.Z)
    except AttributeError:
        try:
            x, y, z = value
            xyz = (x, y, z)
        except (TypeError, ValueError) as exc:
            raise SubCrvInputError(f"SubCrv: invalid {label}: {value!r}") from exc
    return (_D * 3)(*(_f64(c, label) for c in xyz))


def _record_args(curve, closed, eps, mode, side_t):
    is_closed = bool(curve.IsClosed) if closed is None else closed
    if type(is_closed) is not bool or type(mode) is bool or not isinstance(mode, int) or mode < 0:
        raise SubCrvInputError(f"SubCrv: invalid closed/mode ({is_closed!r}, {mode!r})")
    try:
        raw = base64.b64decode(curve.Encode()["data"])
    except Exception as exc:
        raise SubCrvInputError(f"SubCrv: could not encode curve record: {exc}") from exc
    return (_U8 * len(raw)).from_buffer_copy(raw), len(raw), int(is_closed), _f64(eps, "eps"), _f64(side_t, "side_t")


def _raise_for_code(code):
    msg = _ERR_MSGS.get(code)
    if msg is not None:
        raise SubCrvInputError(msg)
    raise NativeSubCrvError(f"SubCrv native protocol failure ({code})")


def _run_plan(call):
    global _native_calls
    buf = array.array("d", [_SENTINEL_F64] * 4)
    needed, wrapped = _SZ(_SENTINEL_LEN), _U8(_SENTINEL_U8)
    try:
        code = call((_D * 4).from_buffer(buf), 4, ctypes.byref(needed), ctypes.byref(wrapped))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeSubCrvError(f"SubCrv native ABI call failed: {exc}") from exc
    if code != _OK:
        if any(v != _SENTINEL_F64 for v in buf) or wrapped.value != _SENTINEL_U8 or (code < 0 and needed.value != _SENTINEL_LEN):
            raise NativeSubCrvError("SubCrv native error wrote output buffers")
        _raise_for_code(code)
    n = needed.value
    if n not in (2, 4) or wrapped.value not in (0, 1):
        raise NativeSubCrvError(f"SubCrv native invalid plan shape: count={n}, wrapped={wrapped.value}")
    intervals = [(float(buf[2 * i]), float(buf[2 * i + 1])) for i in range(n // 2)]
    if any(not (math.isfinite(a) and math.isfinite(b) and a < b) for a, b in intervals):
        raise NativeSubCrvError(f"SubCrv native invalid intervals {intervals!r}")
    _native_calls += 1
    return wrapped.value == 1, intervals


def plan_interval(t_min, t_max, t0, t1, *, closed=False, eps=0.0, mode=MODE_SHORTEST, side_t=0.0, arc_lengths=None):
    if type(closed) is not bool or type(mode) is bool or not isinstance(mode, int) or mode < 0:
        raise SubCrvInputError(f"SubCrv: invalid closed/mode ({closed!r}, {mode!r})")
    args = (_f64(t_min, "t_min"), _f64(t_max, "t_max"), _f64(t0, "t0"), _f64(t1, "t1"), _f64(eps, "eps"),
            int(closed), mode, _f64(side_t, "side_t"))
    if arc_lengths is None:
        arc = (0, 0.0, 0.0)
    else:
        try:
            d, w = arc_lengths
        except (TypeError, ValueError) as exc:
            raise SubCrvInputError(f"SubCrv: invalid arc_lengths {arc_lengths!r}") from exc
        arc = (1, _f64(d, "direct_arc_len"), _f64(w, "wrap_arc_len"))
    fn = _bindings()[0]
    return _run_plan(lambda p, cap, n, wr: fn(*args, *arc, p, cap, n, wr))


def plan_curve_record(curve, t0, t1, *, closed=None, eps=0.0, mode=MODE_SHORTEST, side_t=0.0):
    rec, rlen, cl, fe, fs = _record_args(curve, closed, eps, mode, side_t)
    ft0, ft1 = _f64(t0, "t0"), _f64(t1, "t1")
    fn = _bindings()[1]
    return _run_plan(lambda p, cap, n, wr: fn(rec, rlen, ft0, ft1, fe, cl, mode, fs, p, cap, n, wr))


def plan_curve_record_points(curve, start_point, end_point, *, closed=None, eps=0.0, mode=MODE_SHORTEST, side_t=0.0):
    rec, rlen, cl, fe, fs = _record_args(curve, closed, eps, mode, side_t)
    p0, p1 = _pt3(start_point, "start_point"), _pt3(end_point, "end_point")
    sc = max(1, int(getattr(curve, "SpanCount", 0) or 0))
    fn = _bindings()[2]
    return _run_plan(lambda p, cap, n, wr: fn(rec, rlen, sc, p0, p1, fe, cl, mode, fs, p, cap, n, wr))


def sample_curve_preview(curve, t0, t1, *, samples=48, closed=None, eps=0.0, mode=MODE_SHORTEST, side_t=0.0):
    global _native_calls
    rec, rlen, cl, fe, fs = _record_args(curve, closed, eps, mode, side_t)
    if type(samples) is bool or not isinstance(samples, int) or samples <= 0:
        raise SubCrvInputError(f"SubCrv: invalid samples {samples!r}")
    ft0, ft1 = _f64(t0, "t0"), _f64(t1, "t1")
    fn = _bindings()[3]
    cap = (samples + 10) * 3
    buf = array.array("d", [_SENTINEL_F64] * cap)
    needed = _SZ(_SENTINEL_LEN)
    code = fn(rec, rlen, ft0, ft1, samples, fe, cl, mode, fs, (_D * cap).from_buffer(buf), cap, ctypes.byref(needed))
    if code == _ERR_SHORT:
        cap = needed.value
        buf = array.array("d", [_SENTINEL_F64] * cap)
        code = fn(rec, rlen, ft0, ft1, samples, fe, cl, mode, fs, (_D * cap).from_buffer(buf), cap, ctypes.byref(needed))
    if code != _OK:
        _raise_for_code(code)
    n = needed.value
    if n % 3 != 0 or n > cap:
        raise NativeSubCrvError(f"SubCrv native invalid preview count {n}")
    _native_calls += 1
    return [(float(buf[i]), float(buf[i + 1]), float(buf[i + 2])) for i in range(0, n, 3)]


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
