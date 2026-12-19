"""Required Rust-backed Split/Trim cut-parameter and piece-selection policy.

Python retains ``rhino3dm`` SDK operations (``Curve.Trim``, ``PolyCurve.Append``,
``curve_curve`` intersection hits, and ``nearest`` closest-point queries);
Rust (``native/pure_core/src/curvex_cut_policy.rs``) owns cutter-end snapping,
overlap departure cuts, parameter deduplication, end-filtering, closed-curve
seam opening, and nearest-piece Trim selection.

No Python fallback exists when the native library is missing, stale, or refuses
an input.
"""
from __future__ import annotations

import array
import base64
import ctypes
import math
import operator
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_DEFAULT_OVERLAP_SAMPLES = 120
_MAX_EXTEND_DEPTH = 64
_FIRST_HIT_CAPACITY = 64

_OK = 0
_ERR_SHORT = 1
_ERR_ABI = -1
_ERR_INPUT = -2

_F64P = ctypes.POINTER(ctypes.c_double)
_U8P = ctypes.POINTER(ctypes.c_ubyte)
_SIZEP = ctypes.POINTER(ctypes.c_size_t)

_lock = threading.Lock()
_cache = None
_native_calls = 0


class NativeCutPolicyError(RuntimeError):
    """Required native cut-policy library is missing, stale, or failed ABI checks."""


class CutPolicyInputError(ValueError):
    """Invalid or refused domain, tolerance, cut parameter, or piece distance."""


def _library_name():
    if sys.platform == "win32":
        return "narwhal_pure_core.dll"
    return "libnarwhal_pure_core.so"


def _signature_from_env():
    explicit = os.environ.get(_ENV_PATH)
    if explicit is None:
        return ("packaged", None)
    if explicit == "":
        raise NativeCutPolicyError(
            "NARWHAL_PURE_CORE is set to an empty string; "
            "refusing to run without the packaged library"
        )
    return ("env", explicit)


def _bindings():
    global _cache
    signature = _signature_from_env()
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    path = (
        Path(signature[1]).expanduser()
        if signature[0] == "env"
        else Path(__file__).resolve().parent / "native" / _library_name()
    )
    with _lock:
        if _cache is not None and _cache[0] == signature:
            return _cache[1]
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeCutPolicyError(f"cut-policy native ABI mismatch: {path}")

            snap_fn = lib.narwhal_pure_core_cut_policy_snap_ends_v1
            snap_fn.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            snap_fn.restype = ctypes.c_int32

            overlap_fn = lib.narwhal_pure_core_cut_policy_overlap_cuts_v1
            overlap_fn.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
            ]
            overlap_fn.restype = ctypes.c_int32

            plan_fn = lib.narwhal_pure_core_cut_policy_plan_splits_v1
            plan_fn.argtypes = [
                ctypes.c_double,
                ctypes.c_double,
                ctypes.c_ubyte,
                ctypes.c_ubyte,
                _F64P,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
                _U8P,
            ]
            plan_fn.restype = ctypes.c_int32

            trim_fn = lib.narwhal_pure_core_cut_policy_trim_select_v1
            trim_fn.argtypes = [
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
                _SIZEP,
                ctypes.c_size_t,
                _SIZEP,
            ]
            trim_fn.restype = ctypes.c_int32

            extend_fn = lib.narwhal_pure_core_trim_extend_line_cutter_v1
            extend_fn.argtypes = [
                ctypes.c_char_p,
                ctypes.c_size_t,
                ctypes.c_char_p,
                ctypes.c_size_t,
                ctypes.c_ubyte,
                ctypes.c_double,
                ctypes.c_size_t,
                _F64P,
                ctypes.c_size_t,
                _SIZEP,
                _U8P,
            ]
            extend_fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeCutPolicyError(
                f"required cut-policy native library missing or stale: {path}: {exc}"
            ) from exc
        _cache = (signature, (snap_fn, overlap_fn, plan_fn, trim_fn, extend_fn))
        return _cache[1]


def available() -> bool:
    """Return True when the required native cut-policy library loads cleanly."""
    try:
        _bindings()
        return True
    except NativeCutPolicyError:
        return False


def _reset_for_tests():
    """Clear cached ctypes bindings for isolated tests."""
    global _cache
    with _lock:
        _cache = None


def _pack_f64(values):
    try:
        buf = array.array("d", (float(v) for v in values))
    except (TypeError, ValueError, OverflowError) as exc:
        raise CutPolicyInputError(f"invalid numeric parameter: {exc}") from exc
    n = len(buf)
    ptr = (ctypes.c_double * n).from_buffer(buf) if n else None
    return buf, ptr, n


def _pack_ends(cutter_ends):
    ts = []
    dists = []
    for item in cutter_ends:
        try:
            t, d = item
            ts.append(float(t))
            dists.append(float(d))
        except (TypeError, ValueError, OverflowError) as exc:
            raise CutPolicyInputError(f"invalid cutter-end entry: {exc}") from exc
    t_buf, t_ptr, n = _pack_f64(ts)
    d_buf, d_ptr, _ = _pack_f64(dists)
    return (t_buf, d_buf), t_ptr, d_ptr, n


def _check_code(code: int, op: str):
    if code == _OK:
        return
    if code == _ERR_INPUT:
        raise CutPolicyInputError(f"cut policy {op} rejected invalid input")
    raise NativeCutPolicyError(f"cut policy {op} failed with ABI error code {code}")


def snap_to_cutter_ends(t0: float, t1: float, tol: float, params, cutter_ends) -> list[float]:
    """Snap crossing parameters onto exact cutter-end parameters on ``[t0, t1]``."""
    global _native_calls
    snap_fn = _bindings()[0]
    p_buf, p_ptr, p_len = _pack_f64(params)
    ends_keep, et_ptr, ed_ptr, e_len = _pack_ends(cutter_ends)
    out_len = ctypes.c_size_t()
    capacity = max(1, p_len)
    for _ in range(2):
        out_buf = array.array("d", bytes(8 * capacity))
        out_ptr = (ctypes.c_double * capacity).from_buffer(out_buf)
        code = snap_fn(
            float(t0),
            float(t1),
            float(tol),
            p_ptr,
            p_len,
            et_ptr,
            ed_ptr,
            e_len,
            out_ptr,
            capacity,
            ctypes.byref(out_len),
        )
        if code != _ERR_SHORT:
            break
        capacity = max(1, out_len.value)
    _ = (p_buf, ends_keep)
    _check_code(code, "snap_ends")
    _native_calls += 1
    return list(out_buf[: out_len.value])


def overlap_cut_params(
    t0: float,
    t1: float,
    tol: float,
    overlap_lo: float,
    overlap_hi: float,
    overlap_samples: int,
    point_hits,
    cutter_ends,
) -> list[float]:
    """Compute crossing + overlap departure cut parameters in Rust."""
    global _native_calls
    overlap_fn = _bindings()[1]
    h_buf, h_ptr, h_len = _pack_f64(point_hits)
    ends_keep, et_ptr, ed_ptr, e_len = _pack_ends(cutter_ends)
    out_len = ctypes.c_size_t()
    capacity = max(2, h_len + 2)
    for _ in range(2):
        out_buf = array.array("d", bytes(8 * capacity))
        out_ptr = (ctypes.c_double * capacity).from_buffer(out_buf)
        code = overlap_fn(
            float(t0),
            float(t1),
            float(tol),
            float(overlap_lo),
            float(overlap_hi),
            int(overlap_samples),
            h_ptr,
            h_len,
            et_ptr,
            ed_ptr,
            e_len,
            out_ptr,
            capacity,
            ctypes.byref(out_len),
        )
        if code != _ERR_SHORT:
            break
        capacity = max(1, out_len.value)
    _ = (h_buf, ends_keep)
    _check_code(code, "overlap_cuts")
    _native_calls += 1
    return list(out_buf[: out_len.value])


def plan_splits(
    t0: float,
    t1: float,
    closed: bool,
    dedupe: bool,
    params,
) -> tuple[list[float], bool]:
    """Return ``(ordered_interior_cuts, rejoin_seam)`` from Rust."""
    global _native_calls
    plan_fn = _bindings()[2]
    p_buf, p_ptr, p_len = _pack_f64(params)
    out_len = ctypes.c_size_t()
    rejoin = ctypes.c_ubyte()
    capacity = max(1, p_len)
    for _ in range(2):
        out_buf = array.array("d", bytes(8 * capacity))
        out_ptr = (ctypes.c_double * capacity).from_buffer(out_buf)
        code = plan_fn(
            float(t0),
            float(t1),
            1 if closed else 0,
            1 if dedupe else 0,
            p_ptr,
            p_len,
            out_ptr,
            capacity,
            ctypes.byref(out_len),
            ctypes.byref(rejoin),
        )
        if code != _ERR_SHORT:
            break
        capacity = max(1, out_len.value)
    _ = p_buf
    _check_code(code, "plan_splits")
    _native_calls += 1
    return list(out_buf[: out_len.value]), bool(rejoin.value)


def trim_select(distances) -> tuple[int, list[int]]:
    """Return ``(drop_index, kept_indices)`` for nearest-piece Trim selection."""
    global _native_calls
    trim_fn = _bindings()[3]
    d_buf, d_ptr, d_len = _pack_f64(distances)
    drop_idx = ctypes.c_size_t()
    kept_len = ctypes.c_size_t()
    capacity = max(1, d_len)
    for _ in range(2):
        kept_buf = (ctypes.c_size_t * capacity)()
        code = trim_fn(
            d_ptr,
            d_len,
            ctypes.byref(drop_idx),
            kept_buf,
            capacity,
            ctypes.byref(kept_len),
        )
        if code != _ERR_SHORT:
            break
        capacity = max(1, kept_len.value)
    _ = d_buf
    _check_code(code, "trim_select")
    _native_calls += 1
    return int(drop_idx.value), [int(kept_buf[i]) for i in range(kept_len.value)]


def extend_line_cutter_record_hits(
    target_record: bytes,
    cutter_record: bytes,
    extend_cutting_lines: bool,
    tol: float = 1e-6,
    max_depth: int = 40,
) -> tuple[list[tuple[tuple[float, float, float], float, float]], bool]:
    """Compute curve-cutter hits from encoded records, optionally extending line cutters."""
    global _native_calls
    if not isinstance(target_record, (bytes, bytearray)) or not isinstance(
        cutter_record, (bytes, bytearray)
    ):
        raise CutPolicyInputError("encoded curve records must be bytes")
    target_bytes = bytes(target_record)
    cutter_bytes = bytes(cutter_record)
    if not target_bytes or not cutter_bytes:
        raise CutPolicyInputError("encoded curve records must not be empty")
    try:
        depth = operator.index(max_depth)
        tol_f = float(tol)
    except (TypeError, ValueError, OverflowError) as exc:
        raise CutPolicyInputError(f"invalid tolerance or max_depth: {exc}") from exc
    if not (0 <= depth <= _MAX_EXTEND_DEPTH and math.isfinite(tol_f) and tol_f >= 0.0):
        raise CutPolicyInputError(
            f"tolerance {tol_f!r} must be finite >= 0 and depth {depth} within 0..{_MAX_EXTEND_DEPTH}"
        )

    extend_fn = _bindings()[4]
    out_count = ctypes.c_size_t()
    out_extended = ctypes.c_ubyte()
    capacity = _FIRST_HIT_CAPACITY
    for _ in range(2):
        out_buf = array.array("d", bytes(40 * capacity))
        out_ptr = (ctypes.c_double * (5 * capacity)).from_buffer(out_buf)
        code = extend_fn(
            target_bytes,
            len(target_bytes),
            cutter_bytes,
            len(cutter_bytes),
            1 if extend_cutting_lines else 0,
            tol_f,
            depth,
            out_ptr,
            capacity,
            ctypes.byref(out_count),
            ctypes.byref(out_extended),
        )
        if code != _ERR_SHORT:
            break
        capacity = max(1, out_count.value)
    _check_code(code, "trim_extend_line_cutter")
    _native_calls += 1
    hits = [
        (
            (out_buf[5 * i], out_buf[5 * i + 1], out_buf[5 * i + 2]),
            out_buf[5 * i + 3],
            out_buf[5 * i + 4],
        )
        for i in range(out_count.value)
    ]
    return hits, bool(out_extended.value)


def _curve_is_valid(curve) -> bool:
    if type(curve).__name__ == "PolyCurve" and hasattr(curve, "Explode"):
        return all(_curve_is_valid(seg) for seg in curve.Explode())
    return bool(getattr(curve, "IsValid", False))


def _encode_curve_record(curve, role: str) -> bytes:
    if not _curve_is_valid(curve):
        raise CutPolicyInputError(f"trim: {role} curve ({type(curve).__name__}) is not valid")
    encode = getattr(curve, "Encode", None)
    if not callable(encode):
        raise CutPolicyInputError(
            f"trim: {role} curve ({type(curve).__name__}) cannot be encoded for native solver"
        )
    encoded = encode()
    data = encoded.get("data") if isinstance(encoded, dict) else None
    if not data:
        raise CutPolicyInputError(
            f"trim: {role} curve ({type(curve).__name__}) produced an empty encoded record"
        )
    return base64.b64decode(data)


def extend_line_cutter_hits(
    target_curve,
    cutter_curve,
    extend_cutting_lines: bool = True,
    tol: float = 1e-6,
    max_depth: int = 40,
) -> tuple[list[tuple[tuple[float, float, float], float, float]], bool]:
    """Intersect `target_curve` with `cutter_curve` via Rust, extending line cutters when enabled."""
    target_bytes = _encode_curve_record(target_curve, "target")
    cutter_bytes = _encode_curve_record(cutter_curve, "cutter")
    return extend_line_cutter_record_hits(
        target_bytes,
        cutter_bytes,
        extend_cutting_lines,
        tol=tol,
        max_depth=max_depth,
    )
