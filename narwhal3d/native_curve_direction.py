"""Required Rust-backed direction decision for ``MatchCrvDir``.

Python only marshals sampled curve points through ctypes to ``narwhal_pure_core`` and
validates the reply; the comparison (chord, mid tangent, closed-loop orientation) is Rust's.
There is no Python fallback.
"""
from __future__ import annotations

import array
import ctypes
import os
from pathlib import Path
import sys
import threading

_ABI_VERSION = 1
_ENV_PATH = "NARWHAL_PURE_CORE"
_DP = ctypes.POINTER(ctypes.c_double)
_U8P = ctypes.POINTER(ctypes.c_uint8)

_lock = threading.Lock()
_cache = None

# The refusals Rust returns, as the text a user sees (after "<name>: ").
_REFUSALS = {
    -2: "an open curve cannot be matched with a closed curve",
    -3: "is closed but has no usable plane to compare orientation in",
    -4: "the curve to match is closed but has no usable plane to compare orientation in",
    -5: "has no direction (its start and end coincide and so does its middle)",
}


class NativeCurveDirectionUnavailable(RuntimeError):
    """The required native library is missing, stale, or broke its contract."""


class CurveDirectionRefused(ValueError):
    """Rust refused to compare the two curves; the message says why."""

    def __init__(self, code):
        self.code = code
        super().__init__(_REFUSALS[code])


def _binding():
    global _cache
    explicit = os.environ.get(_ENV_PATH)
    if explicit == "":
        raise NativeCurveDirectionUnavailable(
            "NARWHAL_PURE_CORE is set to an empty string; refusing to fall back")
    signature = explicit or None
    if _cache is not None and _cache[0] == signature:
        return _cache[1]
    name = {"win32": "narwhal_pure_core.dll", "darwin": "libnarwhal_pure_core.dylib"}.get(
        sys.platform, "libnarwhal_pure_core.so")
    path = Path(explicit).expanduser() if explicit else Path(__file__).resolve().parent / "native" / name
    with _lock:
        try:
            lib = ctypes.CDLL(str(path))
            version = lib.narwhal_pure_core_abi_version
            version.argtypes, version.restype = [], ctypes.c_uint32
            if version() != _ABI_VERSION:
                raise NativeCurveDirectionUnavailable(f"MatchCrvDir native ABI mismatch: {path}")
            fn = lib.narwhal_pure_core_curve_direction_match_v1
            fn.argtypes = [ctypes.c_uint8, _DP, ctypes.c_size_t,
                           ctypes.c_uint8, _DP, ctypes.c_size_t, _U8P]
            fn.restype = ctypes.c_int32
        except (AttributeError, OSError) as exc:
            raise NativeCurveDirectionUnavailable(
                f"required MatchCrvDir native library missing or stale: {path}: {exc}") from exc
        _cache = (signature, fn)
        return fn


def _pack(points):
    flat = array.array("d", (float(c) for p in points for c in p))
    return (ctypes.c_double * len(flat)).from_buffer(flat), flat


def must_reverse(reference_closed, reference_points, target_closed, target_points):
    """True when the target must be reversed to match the reference's direction.

    Raises :class:`CurveDirectionRefused` for a pair Rust will not compare.
    """
    fn = _binding()
    ref_view, ref_keep = _pack(reference_points)
    tgt_view, tgt_keep = _pack(target_points)
    out = ctypes.c_uint8(0xA5)
    try:
        code = fn(1 if reference_closed else 0, ref_view, len(reference_points),
                  1 if target_closed else 0, tgt_view, len(target_points), ctypes.byref(out))
    except (ctypes.ArgumentError, OSError, TypeError, ValueError) as exc:
        raise NativeCurveDirectionUnavailable(f"MatchCrvDir native ABI call failed: {exc}") from exc
    del ref_keep, tgt_keep
    if code == 0:
        if out.value not in (0, 1):
            raise NativeCurveDirectionUnavailable("MatchCrvDir native returned an invalid decision")
        return bool(out.value)
    if code in _REFUSALS:
        raise CurveDirectionRefused(code)
    raise NativeCurveDirectionUnavailable(f"MatchCrvDir native protocol failure ({code})")
