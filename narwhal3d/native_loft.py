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
_ERR_SECTION_INVALID_DOMAIN = -10
_ERR_SECTION_DEGENERATE = -11
_ERR_SECTION_INVALID_POINTS = -12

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
        return _cache[1], _cache[2]
    path = (
        Path(signature[1]).expanduser()
        if signature[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1], _cache[2]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeLoftUnavailable(f"Loft native ABI mismatch: {path}")
            plan_fn = lib.narwhal_pure_core_loft_plan_v2
            plan_fn.argtypes = [
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                _DP,
                ctypes.c_ubyte,
                _DP,
                _U8P,
                _DP,
                _SIZEP,
                _U8P,
                _DP,
                ctypes.c_size_t,
                ctypes.c_size_t,
                _U32P,
                _U8P,
                _I32P,
                ctypes.c_size_t,
                _SIZEP,
                _DP,
                ctypes.c_size_t,
                _SIZEP,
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
        except (AttributeError, OSError) as exc:
            raise NativeLoftUnavailable(
                f"required Loft native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, plan_fn, skin_fn, lib)
        return plan_fn, skin_fn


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


def _coerce_float(val, label):
    if type(val) is bool:
        raise NativeLoftError(-8, f"{label} cannot be bool")
    try:
        return float(val)
    except (TypeError, ValueError, OverflowError) as exc:
        raise NativeLoftError(-8, f"{label} must be numeric: {exc}") from exc


def plan_loft(style, closed, start_point, end_point, sections):
    """Validate sections, domains, degeneracy, and options in Rust and return a :class:`LoftPlan`."""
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
    domains = []
    counts = []
    homog_flags = []
    flat_points = []
    for entry in sections:
        if len(entry) != 4:
            raise ValueError("each section entry must be (is_closed, domain, points, is_homogeneous)")
        is_closed, dom, pts, is_homog = entry
        if type(is_closed) is not bool:
            raise ValueError("section is_closed must be bool")
        if type(is_homog) is not bool:
            raise ValueError("section is_homogeneous must be bool")
        if len(dom) != 2:
            raise ValueError("section domain must have 2 bounds")
        flags.append(1 if is_closed else 0)
        domains.append(_coerce_float(dom[0], "loft section domain"))
        domains.append(_coerce_float(dom[1], "loft section domain"))
        homog_flags.append(1 if is_homog else 0)
        stride = 4 if is_homog else 3
        pt_count = 0
        for pt in pts:
            if len(pt) != stride:
                raise ValueError(f"section point must have {stride} coordinates")
            for coord in pt:
                flat_points.append(_coerce_float(coord, "loft section point"))
            pt_count += 1
        counts.append(pt_count)

    n = len(flags)
    if n > _MAX_CURVES:
        raise NativeLoftError(-1, f"loft curve count exceeds limit ({_MAX_CURVES})")
    if len(flat_points) > _MAX_VALUES:
        raise NativeLoftError(-1, f"loft section points exceed limit ({_MAX_VALUES})")

    plan_fn, _ = _bindings()

    sp_arr = array.array("d", sp) if sp is not None else None
    ep_arr = array.array("d", ep) if ep is not None else None
    sp_ptr = (ctypes.c_double * 3).from_buffer(sp_arr) if sp_arr is not None else None
    ep_ptr = (ctypes.c_double * 3).from_buffer(ep_arr) if ep_arr is not None else None
    flags_arr = array.array("B", flags) if n else None
    flags_ptr = (ctypes.c_uint8 * n).from_buffer(flags_arr) if flags_arr is not None else None
    dom_arr = array.array("d", domains) if n else None
    dom_ptr = (ctypes.c_double * (2 * n)).from_buffer(dom_arr) if dom_arr is not None else None
    counts_ptr = (ctypes.c_size_t * n)(*counts) if n else None
    homog_arr = array.array("B", homog_flags) if n else None
    homog_ptr = (ctypes.c_uint8 * n).from_buffer(homog_arr) if homog_arr is not None else None
    pts_len = len(flat_points)
    pts_arr = array.array("d", flat_points) if pts_len else None
    pts_ptr = (ctypes.c_double * pts_len).from_buffer(pts_arr) if pts_arr is not None else None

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
    out_err_section = ctypes.c_size_t(_SENTINEL_LEN)

    try:
        code = plan_fn(
            style_code,
            1 if closed else 0,
            1 if sp is not None else 0,
            sp_ptr,
            1 if ep is not None else 0,
            ep_ptr,
            flags_ptr,
            dom_ptr,
            counts_ptr,
            homog_ptr,
            pts_ptr,
            pts_len,
            n,
            ctypes.byref(out_deg),
            ctypes.byref(out_per),
            row_ptr,
            row_cap,
            ctypes.byref(out_row_len),
            knot_ptr,
            knot_cap,
            ctypes.byref(out_knot_len),
            ctypes.byref(out_err_section),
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
        if code in (
            _ERR_SECTION_INVALID_DOMAIN,
            _ERR_SECTION_DEGENERATE,
            _ERR_SECTION_INVALID_POINTS,
        ):
            if out_row_len.value != _SENTINEL_LEN or out_knot_len.value != _SENTINEL_LEN:
                raise NativeLoftUnavailable("Loft native plan section error wrote output length")
            sec_idx = out_err_section.value
            if not (1 <= sec_idx <= n):
                raise NativeLoftUnavailable("Loft native plan returned out-of-range section index")
            if code == _ERR_SECTION_INVALID_DOMAIN:
                raise NativeLoftError(code, f"loft section {sec_idx} has an invalid domain")
            if code == _ERR_SECTION_DEGENERATE:
                raise NativeLoftError(code, f"loft section {sec_idx} is degenerate (zero length)")
            raise NativeLoftError(code, f"loft section {sec_idx} is not a valid curve")
        if out_err_section.value != _SENTINEL_LEN:
            raise NativeLoftUnavailable("Loft native plan error wrote section index")
        if code in _ERR_MESSAGES:
            msg = _ERR_MESSAGES[code]
            if code == -5:
                total = n + (1 if sp is not None else 0) + (1 if ep is not None else 0)
                msg = f"loft needs at least two sections (got {total})"
            elif code == -6:
                msg = f"closed loft needs at least 3 section curves (got {n})"
            raise NativeLoftError(code, msg)
        raise NativeLoftUnavailable(f"Loft native plan protocol failure ({code})")

    if out_err_section.value != 0:
        raise NativeLoftUnavailable("Loft native plan returned non-zero error section on success")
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

    _, skin_fn = _bindings()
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
