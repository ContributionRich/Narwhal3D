"""Required Rust-backed loft planning and closed periodic skinning adapter.

Python handles host curve coercion, ctypes marshalling, and validation of native
replies. Option/section planning and closed periodic B-spline V-skinning live in
``native/pure_core/src/loft.rs``; no Python fallback remains.
"""
from __future__ import annotations

import array
from dataclasses import dataclass
import ctypes
import math
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_MAX_CURVES = 2048
_MAX_VALUES = 6_000_000

_SENTINEL_U32 = 0xA5A5_5A5A
_SENTINEL_U8 = 0xA5
_SENTINEL_I32 = -0x5A5A_5A5B
_SENTINEL_LEN = 0xDEAD_BEEF
_SENTINEL_F64 = math.nan

STYLE_CODES = {
    "normal": 0,
    "smooth": 0,
    "tight": 1,
    "uniform": 2,
    "loose": 3,
    "straight": 4,
}

_SKIN_STYLES = {
    "normal": 0,
    "smooth": 0,
    "chord": 0,
    "tight": 1,
    "sqrtchrd": 1,
    "uniform": 2,
}

_SECTION_MESSAGES = {
    -10: "loft section {} is not a valid curve",
    -11: "loft section {} has an invalid domain",
    -12: "loft section {} is degenerate (zero length)",
}

_ERR_MESSAGES = {
    -2: "unsupported loft style",
    -3: "closed loft cannot be combined with Point option",
    -4: "loft needs at least one curve section (all-point loft is invalid)",
    -5: "loft needs at least two sections",
    -6: "closed loft needs at least 3 section curves",
    -7: "loft curves must be all open or all closed",
    -8: "loft taper point must have finite coordinates",
    -9: "closed loft interpolation system is singular",
}

_U8P = ctypes.POINTER(ctypes.c_uint8)
_U32P = ctypes.POINTER(ctypes.c_uint32)
_I32P = ctypes.POINTER(ctypes.c_int32)
_DP = ctypes.POINTER(ctypes.c_double)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeLoftUnavailable(RuntimeError):
    """Required native loft support is missing, stale, or failed protocol checks."""


class NativeLoftError(ValueError):
    """Loft input or option combination refused by pure_core."""

    def __init__(self, status: int, message: str):
        self.status = status
        super().__init__(message)


@dataclass(frozen=True)
class LoftPlan:
    degree_v: int
    is_periodic_v: bool
    row_tags: tuple[int, ...]
    knots_v: tuple[float, ...]


def _library_name():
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
        raise NativeLoftUnavailable(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to fall back to the packaged library"
        )
    return ("env", explicit)


def _bindings():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1], _cache[2], _cache[3]
    path = (
        Path(signature[1]).expanduser()
        if signature[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1], _cache[2], _cache[3]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeLoftUnavailable(f"Loft native ABI mismatch: {path}")
            plan_fn = lib.narwhal_pure_core_loft_plan_v1
            plan_fn.argtypes = [
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                _DP,
                ctypes.c_ubyte,
                _DP,
                _U8P,
                ctypes.c_size_t,
                _U32P,
                _U8P,
                _I32P,
                ctypes.c_size_t,
                _SIZEP,
                _DP,
                ctypes.c_size_t,
                _SIZEP,
            ]
            plan_fn.restype = ctypes.c_int32

            skin_fn = lib.narwhal_pure_core_loft_closed_skin_v1
            skin_fn.argtypes = [
                _DP,
                ctypes.c_size_t,
                ctypes.c_size_t,
                ctypes.c_ubyte,
                _DP,
                ctypes.c_size_t,
                _DP,
                ctypes.c_size_t,
                _SIZEP,
                _SIZEP,
            ]
            skin_fn.restype = ctypes.c_int32

            validate_fn = lib.narwhal_pure_core_loft_validate_sections_v1
            validate_fn.argtypes = [
                ctypes.c_size_t,
                _U8P,
                _DP,
                _SIZEP,
                _DP,
                _SIZEP,
            ]
            validate_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeLoftUnavailable(
                f"required Loft native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, plan_fn, skin_fn, validate_fn, lib)
        return plan_fn, skin_fn, validate_fn


def _coerce_point(pt, label):
    if pt is None:
        return None
    if hasattr(pt, "Location"):
        pt = pt.Location
    if hasattr(pt, "X"):
        coords = (pt.X, pt.Y, pt.Z)
    else:
        if isinstance(pt, (str, bytes)) or not hasattr(pt, "__len__") or len(pt) != 3:
            raise NativeLoftError(-8, f"loft {label} point must have 3 coordinates")
        coords = tuple(pt)
    out = []
    for c in coords:
        if type(c) is bool:
            raise NativeLoftError(-8, f"loft {label} point coordinate cannot be bool")
        try:
            out.append(float(c))
        except (TypeError, ValueError, OverflowError) as exc:
            raise NativeLoftError(-8, f"loft {label} point must be numeric: {exc}") from exc
    return tuple(out)


def validate_sections(sections):
    """Refuse an invalid, empty-domain or zero-length section in Rust.

    ``sections`` is a sequence of ``(is_valid_curve, (t0, t1), points)`` where ``points`` are
    homogeneous ``(x*w, y*w, z*w, w)`` rows (samples with ``w = 1`` when a curve has no NURBS form).
    """
    global _native_calls
    n = len(sections)
    if n > _MAX_CURVES:
        raise NativeLoftError(-1, f"loft curve count exceeds limit ({_MAX_CURVES})")
    if n == 0:
        return
    flags = array.array("B", [1 if valid else 0 for valid, _, _ in sections])
    domains = array.array("d")
    counts = array.array("Q")
    coords = array.array("d")
    for valid, domain, points in sections:
        domains.extend((float(domain[0]), float(domain[1])))
        if not valid:
            points = ((0.0, 0.0, 0.0, 1.0), (0.0, 0.0, 0.0, 1.0))
        counts.append(len(points))
        for p in points:
            coords.extend((float(p[0]), float(p[1]), float(p[2]), float(p[3])))
    _, _, validate_fn = _bindings()
    bad = ctypes.c_size_t(0)
    try:
        code = validate_fn(
            n,
            (ctypes.c_uint8 * n).from_buffer(flags),
            (ctypes.c_double * len(domains)).from_buffer(domains),
            (ctypes.c_size_t * n).from_buffer(counts),
            (ctypes.c_double * len(coords)).from_buffer(coords),
            ctypes.byref(bad),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeLoftUnavailable(f"Loft native section ABI call failed: {exc}") from exc
    _native_calls += 1
    if code == 0:
        return
    if code in _SECTION_MESSAGES and bad.value >= 1:
        raise NativeLoftError(code, _SECTION_MESSAGES[code].format(bad.value))
    raise NativeLoftUnavailable(f"Loft native section validation protocol failure ({code})")


def plan_loft(style, closed, start_point, end_point, curve_closed_flags):
    """Validate options and curve sections in Rust and return a :class:`LoftPlan`."""
    global _native_calls
    st_key = (style or "").lower()
    if st_key not in STYLE_CODES:
        raise NativeLoftError(-2, f"loft style '{style}' not implemented")
    style_code = STYLE_CODES[st_key]

    if type(closed) is not bool:
        raise ValueError("closed must be a bool")
    sp = _coerce_point(start_point, "start")
    ep = _coerce_point(end_point, "end")

    flags = []
    for flag in curve_closed_flags:
        if type(flag) is not bool:
            raise ValueError("curve_closed_flags entries must be bool")
        flags.append(1 if flag else 0)
    n = len(flags)
    if n > _MAX_CURVES:
        raise NativeLoftError(-1, f"loft curve count exceeds limit ({_MAX_CURVES})")

    plan_fn, _, _ = _bindings()

    sp_arr = array.array("d", sp) if sp is not None else None
    ep_arr = array.array("d", ep) if ep is not None else None
    sp_ptr = (ctypes.c_double * 3).from_buffer(sp_arr) if sp_arr is not None else None
    ep_ptr = (ctypes.c_double * 3).from_buffer(ep_arr) if ep_arr is not None else None
    flags_arr = array.array("B", flags) if n else None
    flags_ptr = (ctypes.c_uint8 * n).from_buffer(flags_arr) if flags_arr is not None else None

    row_cap = n + 5
    knot_cap = n + 8
    row_arr = array.array("i", [_SENTINEL_I32]) * row_cap
    row_ptr = (ctypes.c_int32 * row_cap).from_buffer(row_arr)
    knot_arr = array.array("d", [_SENTINEL_F64]) * knot_cap
    knot_ptr = (ctypes.c_double * knot_cap).from_buffer(knot_arr)

    out_deg = ctypes.c_uint32(_SENTINEL_U32)
    out_per = ctypes.c_uint8(_SENTINEL_U8)
    out_row_len = ctypes.c_size_t(_SENTINEL_LEN)
    out_knot_len = ctypes.c_size_t(_SENTINEL_LEN)

    try:
        code = plan_fn(
            style_code,
            1 if closed else 0,
            1 if sp is not None else 0,
            sp_ptr,
            1 if ep is not None else 0,
            ep_ptr,
            flags_ptr,
            n,
            ctypes.byref(out_deg),
            ctypes.byref(out_per),
            row_ptr,
            row_cap,
            ctypes.byref(out_row_len),
            knot_ptr,
            knot_cap,
            ctypes.byref(out_knot_len),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeLoftUnavailable(f"Loft native plan ABI call failed: {exc}") from exc

    if code != 0:
        if (
            out_deg.value != _SENTINEL_U32
            or out_per.value != _SENTINEL_U8
            or any(v != _SENTINEL_I32 for v in row_arr)
            or any(not math.isnan(v) for v in knot_arr)
        ):
            raise NativeLoftUnavailable("Loft native plan error wrote output buffer")
        if code in _ERR_MESSAGES:
            msg = _ERR_MESSAGES[code]
            if code == -5:
                total = n + (1 if sp is not None else 0) + (1 if ep is not None else 0)
                msg = f"loft needs at least two sections (got {total})"
            elif code == -6:
                msg = f"closed loft needs at least 3 section curves (got {n})"
            raise NativeLoftError(code, msg)
        raise NativeLoftUnavailable(f"Loft native plan protocol failure ({code})")

    rlen = out_row_len.value
    klen = out_knot_len.value
    if not (0 < rlen <= row_cap and 0 <= klen <= knot_cap):
        raise NativeLoftUnavailable("Loft native plan returned out-of-range lengths")
    if out_per.value not in (0, 1) or out_deg.value not in (1, 2, 3):
        raise NativeLoftUnavailable("Loft native plan returned invalid degree or periodicity")

    tags = tuple(int(row_arr[i]) for i in range(rlen))
    knots = tuple(float(knot_arr[i]) for i in range(klen))
    if any(not math.isfinite(k) for k in knots) or any(a > b for a, b in zip(knots, knots[1:])):
        raise NativeLoftUnavailable("Loft native plan returned invalid knot vector")

    _native_calls += 1
    return LoftPlan(
        degree_v=int(out_deg.value),
        is_periodic_v=bool(out_per.value),
        row_tags=tags,
        knots_v=knots,
    )


def closed_skin_control_net(sections, style="Normal"):
    """Compute exact periodic cubic V-skinning in Rust for ``k >= 3`` sections.

    Returns ``(net, full_knots, 3)`` where ``net[u][v]`` has ``width`` columns
    and ``k + 3`` wrapped V control points, and ``full_knots`` has length ``k + 7``.
    """
    global _native_calls
    st_key = (style or "").lower()
    if st_key not in _SKIN_STYLES:
        raise NativeLoftError(-2, f"unsupported closed skin style {style!r}")
    style_code = _SKIN_STYLES[st_key]

    rows = [list(r) for r in sections]
    k = len(rows)
    if k < 3:
        raise NativeLoftError(-6, f"closed loft needs at least 3 section curves (got {k})")
    width = len(rows[0])
    if width == 0 or any(len(r) != width for r in rows):
        raise ValueError("closed skinning requires non-empty equal-width compatible sections")
    if k > _MAX_CURVES or width > _MAX_CURVES or k * width * 3 > _MAX_VALUES:
        raise NativeLoftError(-1, "closed skinning exceeds native size limits")

    flat = array.array("d", (float(c) for r in rows for p in r for c in p[:3]))
    if len(flat) != k * width * 3 or any(not math.isfinite(v) for v in flat):
        raise NativeLoftError(-1, "closed skinning requires finite 3D control points")

    _, skin_fn, _ = _bindings()
    net_cap = width * (k + 3) * 3
    knot_cap = k + 7
    net_arr = array.array("d", [_SENTINEL_F64]) * net_cap
    knot_arr = array.array("d", [_SENTINEL_F64]) * knot_cap
    in_ptr = (ctypes.c_double * len(flat)).from_buffer(flat)
    net_ptr = (ctypes.c_double * net_cap).from_buffer(net_arr)
    knot_ptr = (ctypes.c_double * knot_cap).from_buffer(knot_arr)
    out_net_len = ctypes.c_size_t(_SENTINEL_LEN)
    out_knot_len = ctypes.c_size_t(_SENTINEL_LEN)

    try:
        code = skin_fn(
            in_ptr,
            k,
            width,
            style_code,
            net_ptr,
            net_cap,
            knot_ptr,
            knot_cap,
            ctypes.byref(out_net_len),
            ctypes.byref(out_knot_len),
        )
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeLoftUnavailable(f"Loft closed skin native ABI call failed: {exc}") from exc

    if code != 0:
        if any(not math.isnan(v) for v in net_arr) or any(not math.isnan(v) for v in knot_arr):
            raise NativeLoftUnavailable("Loft closed skin error wrote output buffer")
        if code in _ERR_MESSAGES:
            raise NativeLoftError(code, _ERR_MESSAGES[code])
        raise NativeLoftUnavailable(f"Loft closed skin protocol failure ({code})")

    if out_net_len.value != net_cap or out_knot_len.value != knot_cap:
        raise NativeLoftUnavailable("Loft closed skin returned mismatched output lengths")
    if any(not math.isfinite(v) for v in net_arr) or any(not math.isfinite(v) for v in knot_arr):
        raise NativeLoftUnavailable("Loft closed skin returned non-finite output")
    if any(a > b for a, b in zip(knot_arr, knot_arr[1:])):
        raise NativeLoftUnavailable("Loft closed skin returned non-monotonic knots")

    stride = k + 3
    cols = []
    for i in range(width):
        base = i * stride * 3
        cols.append([
            (net_arr[base + 3 * j], net_arr[base + 3 * j + 1], net_arr[base + 3 * j + 2])
            for j in range(stride)
        ])

    _native_calls += 1
    return cols, list(knot_arr), 3


def _reset_for_tests():
    global _cache, _native_calls
    with _lock:
        _cache = None
        _native_calls = 0
